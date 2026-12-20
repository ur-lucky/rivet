mod backup;
mod catalog;
mod cloud;
mod codegen;
mod config;
mod gist;
mod media;
mod migrate;
mod publish;
mod recovery;
mod settings;
mod state;

use crate::{
    catalog::Kind,
    cloud::Cloud,
    config::{Project, id},
    state::Store,
};
use anyhow::{Context, Result, bail, ensure};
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
struct ProvisionOptions {
    #[arg(long, value_name = "ROBUX", default_value_t = 0)]
    badge_budget: u64,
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
enum StateCommand {
    /// Create a secret Gist and print its configuration
    InitGist,
    /// Release an abandoned Gist lock after verifying its runner has stopped
    UnlockGist {
        #[arg(long)]
        owner: String,
    },
    /// Copy saved state to a different backend
    Migrate {
        #[arg(long)]
        from_config: PathBuf,
        #[arg(long)]
        to_config: PathBuf,
        #[arg(long)]
        history_only: bool,
    },
}
#[derive(Subcommand)]
enum Action {
    /// Create or migrate a state backend
    State {
        #[command(subcommand)]
        command: StateCommand,
    },
    /// Initialize a project using existing Roblox universe and place IDs
    Init {
        /// Defaults to the --config extension, or yaml
        #[arg(long)]
        format: Option<String>,
        #[arg(long)]
        universe_id: String,
        #[arg(long)]
        place_id: String,
        #[arg(long, default_value = "dist/{env}/main.rbxl")]
        file: String,
    },
    /// Preview a deployment, or only the settings changed by apply
    Plan {
        #[command(flatten)]
        target: Target,
        /// Preview listing, media, and game settings without reading catalog or place history
        #[arg(long, conflicts_with_all = ["place", "file"])]
        settings_only: bool,
    },
    /// List remotely owned resources for review
    Discover { kind: Kind },
    /// Bind a reviewed remote ID to a declared resource
    Adopt { kind: Kind, key: String, id: String },
    /// Reserve missing catalog IDs and write the generated Luau module for your build
    Provision {
        #[command(flatten)]
        options: ProvisionOptions,
    },
    /// Regenerate the game module from saved bindings
    Generate {
        #[arg(long)]
        version: Option<String>,
    },
    /// Apply listing, media, and game settings without publishing or changing the catalog
    Apply {
        #[arg(long)]
        accept_private_server_price: bool,
    },
    /// Reconcile the environment and publish changed places. Exit 3 requests a build and exit 4 requests upload recovery
    Deploy {
        #[command(flatten)]
        options: ProvisionOptions,
        #[arg(long)]
        accept_private_server_price: bool,
        #[command(flatten)]
        target: Target,
    },
    /// Publish exact bytes from an explicit or configured file. Exit 4 requests upload recovery
    Publish(Target),
    /// List confirmed releases and any unfinished publication
    Releases,
    /// Restore place versions. Use a reviewed config change to revert catalog or settings
    Rollback {
        release: String,
        #[arg(long)]
        before: bool,
        #[arg(long)]
        place: Option<String>,
    },
    /// Inspect saved checkpoints and preview or apply a recovery action
    Recover(recovery::Recover),
    /// Restart the servers of the selected universe
    Restart,
}
fn provision(
    p: &Project,
    store: &mut Store,
    cloud: &Cloud,
    options: &ProvisionOptions,
) -> Result<bool> {
    settings::verified_universe(p, cloud)?;
    catalog::sync(p, store, cloud, false, true, options.badge_budget)?;
    let build_required = store.data.needs_codegen;
    codegen::generate(p, store, options.version.as_deref())?;
    Ok(build_required)
}

fn run(cli: Cli) -> Result<i32> {
    // Load environment variables before starting any clients or worker threads.
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(err) if err.not_found() => {}
        Err(dotenvy::Error::LineParse(_, _)) => bail!("could not parse .env"),
        Err(err) => return Err(err).context("loading .env"),
    }

    if let Action::Init {
        format,
        universe_id,
        place_id,
        file,
    } = &cli.command
    {
        config::init(
            cli.config.as_deref(),
            format.as_deref(),
            &cli.env,
            universe_id,
            place_id,
            file,
        )?;
        return Ok(0);
    }
    if let Action::State { command } = &cli.command {
        match command {
            StateCommand::InitGist => gist::init()?,
            StateCommand::UnlockGist { owner } => {
                let p = Project::load(cli.config.as_deref(), &cli.env)?;
                ensure!(
                    p.state.kind() == config::BackendKind::Gist,
                    "environment does not use Gist state"
                );
                gist::Gist::unlock(p.state.gist_id.as_deref(), &p.universe(), owner)?;
            }
            StateCommand::Migrate {
                from_config,
                to_config,
                history_only,
            } => migrate::run(from_config, to_config, &cli.env, *history_only)?,
        }
        return Ok(0);
    }
    let p = Project::load(cli.config.as_deref(), &cli.env)?;
    if let Action::Recover(options) = &cli.command {
        recovery::run(&p, cli.config.as_deref(), options)?;
        return Ok(0);
    }
    if let Action::Discover { kind } = &cli.command {
        println!(
            "{}",
            serde_json::to_string_pretty(&catalog::list(&Cloud::new()?, &p.universe(), *kind)?)?
        );
        return Ok(0);
    }
    let mut store = if matches!(cli.command, Action::Plan { .. } | Action::Releases) {
        Store::read_only(&p)?
    } else {
        Store::open(&p)?
    };
    match cli.command {
        Action::Init { .. } | Action::State { .. } | Action::Recover(_) => unreachable!(),
        Action::Generate { version } => codegen::generate(&p, &mut store, version.as_deref())?,
        Action::Discover { .. } => unreachable!(),
        Action::Adopt { kind, key, id } => {
            catalog::adopt(&p, &mut store, &Cloud::new()?, kind, &key, &id)?
        }
        Action::Plan {
            target,
            settings_only,
        } => {
            let c = Cloud::new()?;
            if settings_only {
                println!("Previewing listing, media and settings for {}.", p.env);
                settings::sync(&p, &mut store, &c, true, false)?;
            } else {
                let keys = publish::target_keys(
                    &p,
                    target.place.as_deref(),
                    target.file.as_deref(),
                    None,
                )?;
                println!(
                    "Previewing catalog and settings for {}. Place builds selected for upload: {}.",
                    p.env,
                    keys.join(", ")
                );
                println!(
                    "Rollback restores published place versions. Catalog and settings reversions use config changes."
                );
                catalog::sync(&p, &mut store, &c, true, false, 0)?;
                settings::sync(&p, &mut store, &c, true, false)?;
                publish::plan(&p, &store, &c, &keys, target.file.as_deref())?;
            }
        }
        Action::Provision { options } => {
            let c = Cloud::new()?;
            c.verify(&p.universe(), &id(&p.places[&p.start_place].place_id)?)?;
            provision(&p, &mut store, &c, &options)?;
        }
        Action::Apply {
            accept_private_server_price,
        } => {
            settings::sync(
                &p,
                &mut store,
                &Cloud::new()?,
                false,
                accept_private_server_price,
            )?;
        }
        Action::Deploy {
            options,
            accept_private_server_price,
            target,
        } => {
            let keys =
                publish::target_keys(&p, target.place.as_deref(), target.file.as_deref(), None)?;
            let c = Cloud::new()?;
            let supersede = publish::can_supersede(
                store.data.active.as_ref(),
                &keys,
                options.version.as_deref(),
            );
            if store.data.active.is_none() || supersede {
                for key in &keys {
                    publish::input_path(&p, key, target.file.as_deref())?;
                    c.verify(&p.universe(), &id(&p.places[key].place_id)?)?;
                }
                if !keys.contains(&p.start_place) {
                    c.verify(&p.universe(), &id(&p.places[&p.start_place].place_id)?)?;
                }
                if provision(&p, &mut store, &c, &options)? {
                    println!("build_required");
                    return Ok(3);
                }
            }
            publish::run(
                &p,
                &mut store,
                &c,
                target.place.as_deref(),
                target.file.as_deref(),
                publish::Publication::Deploy {
                    version: options.version.as_deref(),
                    supersede,
                },
                |s| {
                    catalog::sync(&p, s, &c, false, false, options.badge_budget)?;
                    settings::sync(&p, s, &c, false, accept_private_server_price)
                },
            )?;
        }
        Action::Publish(t) => publish::run(
            &p,
            &mut store,
            &Cloud::new()?,
            t.place.as_deref(),
            t.file.as_deref(),
            publish::Publication::Publish,
            |_| Ok(()),
        )?,
        Action::Rollback {
            release,
            place,
            before,
        } => publish::run(
            &p,
            &mut store,
            &Cloud::new()?,
            place.as_deref(),
            None,
            publish::Publication::Rollback(&release, before),
            |_| Ok(()),
        )?,
        Action::Releases => println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"releases":store.data.releases,"active":store.data.active})
            )?
        ),
        Action::Restart => Cloud::new()?.restart(&p.universe())?,
    }
    Ok(0)
}
fn main() {
    match run(Cli::parse()) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("rivet: {err:#}");
            std::process::exit(if err.is::<publish::RecoveryRequired>() {
                4
            } else {
                1
            })
        }
    }
}
