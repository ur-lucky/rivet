mod catalog;
mod cloud;
mod codegen;
mod config;
mod media;
mod publish;
mod settings;
mod state;

use crate::{
    catalog::Kind,
    cloud::Cloud,
    config::{Project, id},
    state::Store,
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "rivet",
    version,
    about = "Manage Roblox infrastructure and publish externally built places"
)]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true, default_value = "dev")]
    env: String,
    #[command(subcommand)]
    command: Action,
}
#[derive(Args)]
struct Apply {
    #[arg(long, value_name = "ROBUX", default_value_t = 0)]
    badge_budget: u64,
    #[arg(long)]
    accept_private_server_price: bool,
    #[arg(long)]
    version: Option<String>,
}
#[derive(Args)]
struct Target {
    #[arg(long)]
    place: Option<String>,
    #[arg(long)]
    file: Option<PathBuf>,
}
#[derive(Subcommand)]
enum Action {
    /// Initialize a project using existing Roblox universe and place IDs
    Init {
        #[arg(long, default_value = "yaml")]
        format: String,
        #[arg(long)]
        universe_id: String,
        #[arg(long)]
        place_id: String,
        #[arg(long, default_value = "dist/{env}/main.rbxl")]
        file: String,
    },
    /// Compare desired resources with Roblox
    Plan,
    /// List remotely owned resources for review
    Discover { kind: Kind },
    /// Bind a reviewed remote ID to a declared resource
    Adopt { kind: Kind, key: String, id: String },
    /// Clear an uncertain create after verifying no remote item exists
    ClearCreate {
        kind: Kind,
        key: String,
        #[arg(long, required = true)]
        confirmed_absent: bool,
    },
    /// Create or update resources and write the generated module
    Provision {
        #[command(flatten)]
        apply: Apply,
        #[arg(long)]
        reserve_ids: bool,
    },
    /// Regenerate the game module from saved bindings
    Generate {
        #[arg(long)]
        version: Option<String>,
    },
    /// Apply resources and publish supplied files. Exit 3 means an external build is needed
    Deploy {
        #[command(flatten)]
        apply: Apply,
        #[command(flatten)]
        target: Target,
    },
    /// Publish exact bytes from an explicit or configured file
    Publish(Target),
    /// List confirmed releases and any unfinished publication
    Releases,
    /// Republish an archived release
    Rollback {
        release: String,
        #[arg(long)]
        place: Option<String>,
    },
    /// Resume an uncertain upload or acknowledge a completed restart
    RecoverPublish {
        #[arg(long)]
        place: Option<String>,
        #[arg(long)]
        operation: Option<String>,
        #[arg(long, conflicts_with = "operation")]
        retry: bool,
        #[arg(long)]
        ack_restart: bool,
    },
    /// Restart the servers of the selected universe
    Restart,
}
fn run(cli: Cli) -> Result<i32> {
    if let Action::Init {
        format,
        universe_id,
        place_id,
        file,
    } = &cli.command
    {
        config::init(format, &cli.env, universe_id, place_id, file)?;
        return Ok(0);
    }
    let p = Project::load(cli.config.as_deref(), &cli.env)?;
    let mut store = Store::open(&p)?;
    let cloud = || Cloud::new(&p.env);
    match cli.command {
        Action::Init { .. } => unreachable!(),
        Action::Generate { version } => codegen::generate(&p, &mut store, version.as_deref())?,
        Action::Discover { kind } => println!(
            "{}",
            serde_json::to_string_pretty(&catalog::list(&cloud()?, &p.universe(), kind)?)?
        ),
        Action::Adopt { kind, key, id } => {
            catalog::adopt(&p, &mut store, &cloud()?, kind, &key, &id)?
        }
        Action::ClearCreate {
            kind,
            key,
            confirmed_absent,
        } => {
            let k = format!("{}.{key}", kind.key());
            let name = store
                .data
                .pending_creates
                .get(&k)
                .context("no pending creation")?;
            let live = catalog::list(&cloud()?, &p.universe(), kind)?;
            ensure!(
                confirmed_absent && !live.iter().any(|r| r["name"] == *name),
                "matching item exists; review and adopt it"
            );
            store.data.pending_creates.remove(&k);
            store.save()?;
        }
        Action::Plan => {
            let c = cloud()?;
            catalog::sync(&p, &mut store, &c, true, false, 0)?;
            settings::sync(&p, &mut store, &c, true, false)?;
        }
        Action::Provision { apply, reserve_ids } => {
            let c = cloud()?;
            c.verify(&p.universe(), &id(&p.places[&p.start_place].place_id)?)?;
            catalog::sync(&p, &mut store, &c, false, reserve_ids, apply.badge_budget)?;
            codegen::generate(&p, &mut store, apply.version.as_deref())?;
            store.data.needs_codegen = false;
            store.save()?;
            if !reserve_ids {
                settings::sync(&p, &mut store, &c, false, apply.accept_private_server_price)?;
            }
        }
        Action::Deploy { apply, target } => {
            let c = cloud()?;
            c.verify(&p.universe(), &id(&p.places[&p.start_place].place_id)?)?;
            if store.data.active.is_none() {
                catalog::sync(&p, &mut store, &c, false, true, apply.badge_budget)?;
                let rebuild = store.data.needs_codegen;
                codegen::generate(&p, &mut store, apply.version.as_deref())?;
                store.data.needs_codegen = false;
                store.save()?;
                if rebuild {
                    println!("build_required");
                    return Ok(3);
                }
                catalog::sync(&p, &mut store, &c, false, false, apply.badge_budget)?;
                settings::sync(&p, &mut store, &c, false, apply.accept_private_server_price)?;
            }
            publish::run(
                &p,
                &mut store,
                &c,
                target.place.as_deref(),
                target.file.as_deref(),
                None,
            )?;
        }
        Action::Publish(t) => publish::run(
            &p,
            &mut store,
            &cloud()?,
            t.place.as_deref(),
            t.file.as_deref(),
            None,
        )?,
        Action::Rollback { release, place } => publish::run(
            &p,
            &mut store,
            &cloud()?,
            place.as_deref(),
            None,
            Some(&release),
        )?,
        Action::Releases => println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"releases":store.data.releases,"active":store.data.active})
            )?
        ),
        Action::RecoverPublish {
            place,
            operation,
            retry,
            ack_restart,
        } => publish::recover(
            &mut store,
            place.as_deref(),
            operation.as_deref(),
            retry,
            ack_restart,
        )?,
        Action::Restart => cloud()?.restart(&p.universe())?,
    }
    Ok(0)
}
fn main() {
    match run(Cli::parse()) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("rivet: {err:#}");
            std::process::exit(1)
        }
    }
}
