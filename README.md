# Rivet

Rivet manages Roblox experience infrastructure, generates a typed Luau module with real resource IDs, and publishes the exact place files supplied by your build. It runs as a standalone binary on Windows, Linux, and macOS.

To deploy a game, create a Roblox API key and choose where Rivet stores its state. [Roblox API key setup and required permissions](docs/api-keys.md) · [State backend setup](docs/state-setup.md)

## Install and authenticate

Install Rivet in your game project through Rokit. Commit the updated `rokit.toml` so local development and CI use the same prebuilt CLI.

```sh
rokit add ur-lucky/rivet@0.4.0
rivet --version
```

Create a user-owned Roblox Open Cloud key with the operations your game needs. The guide walks through Creator Dashboard and the optional separate read key. [Set up your Roblox API key](docs/api-keys.md)

In PowerShell, enter the deployment key and initialize a config with your existing universe and place IDs.

```powershell
$env:RIVET_API_KEY = [System.Net.NetworkCredential]::new('', (Read-Host 'Deployment key' -AsSecureString)).Password
rivet init --format yaml --env production --universe-id 123 --place-id 456
```

For local runs, you can put `RIVET_API_KEY` in a gitignored `.env` file. Rivet loads the nearest `.env` in the working directory or its parents and preserves any variables already set in the shell. [Local credential setup](docs/api-keys.md#set-the-keys-locally)

## Your first project

Running `rivet init --env production --universe-id 123 --place-id 456` creates this YAML. Supply the IDs of your existing universe and start place.

```yaml
# yaml-language-server: $schema=./rivet-editor/v0.4.0/rivet.schema.json
schemaVersion: 1
startPlace: main
environments:
  production:
    universeId: "123"
    places:
      main:
        placeId: "456"
        file: dist/{env}/main.rbxl
```

To sell your first product, add a top-level `products` block. The game can read the resulting ID from `deployment.products.coins100`.

```yaml
products:
  coins100: { name: 100 Coins, price: 25 }
```

Commit the config and the matching `rivet-editor/` files. Rivet generates `src/shared/deployment.luau` during provisioning and adds the module path to `.gitignore`. Once you have multiple environments, you can move shared place fields such as `places.main.file` to the top level and keep each destination ID under its environment.

Use the [reusable GitHub Actions](actions/README.md) to provision, deploy, publish, or roll back from your own workflows.

## Release a game

1. Run `rivet plan --env production` to see live catalog, listing, and place differences.
2. Run `rivet provision --env production --version 1.4.0`. Rivet reuses saved IDs, creates missing shop items off sale and badges disabled, and writes the gitignored `deployment.luau`. Deploy applies changes to existing items and experience settings after the build.
3. Run your project's existing build and write its output to `dist/production/main.rbxl`, the path configured by `init`. Include the generated module wherever your game expects it. The start place ID is available as `deployment.places.main.assetId`.
4. Retain the finished artifact in CI for deployment and any configured approval. Run `rivet deploy --env production --place main` to reconcile the remaining changes and publish. When deploy discovers a new binding, it writes codegen and exits **3** with `build_required`. Repeat the external build before resuming.
5. For publication alone, use `rivet publish --env production --place main --file dist/production/main.rbxl`. Both commands also accept the configured place file. Omit `--place` to target all configured places. An explicit file requires a single target.

Rivet verifies the destination, uploads exactly the supplied bytes and polls Roblox for the confirmed published version. `rivet releases --env production` lists the uploaded SHA-256 and that version for each place. Catalog reversions use a reviewed config change. See the [Roblox publishing limitations](https://create.roblox.com/docs/cloud/guides/usage-place-publishing#limitations) for instance types that require Studio.

`deploy --place main` reconciles the environment and selects main for upload. Rivet validates the target before reserving IDs. When no rebuild is needed, it reads the selected builds before applying remaining catalog and settings changes.

Use the same target and file flags for a deployment preview, for example `rivet plan --env production --place main --file candidate.rbxl`. The catalog and settings preview covers the environment. The build comparison covers the selected places. Plans read a state snapshot without acquiring a writer lock.

### First GitHub Actions deployment

Copy [deploy.yml](examples/github-actions/deploy.yml) into your game’s `.github/workflows/` directory on the default branch. It reserves IDs, builds one place with Rojo, and passes the finished file to a fresh runner for deployment.

1. Pin Rivet with `rokit add ur-lucky/rivet@0.4.0` and your project’s Rojo version in `rokit.toml`. Map the generated module into `default.project.json`. If your project uses another build command, have it write `main.rbxl`. The example targets the starter place key `main`. For a different key, edit the deploy action’s `place` input.
2. Configure shared state for the selected universe. For Gist, run `rivet state init-gist`, set `state: { backend: gist }` in your config, and add the repository secrets `RIVET_GIST_ID` and `RIVET_GIST_TOKEN`. Add the repository secret `RIVET_API_KEY` and optionally `RIVET_READ_API_KEY` for split credentials. For S3, configure the bucket and authenticate **both** jobs. [Roblox key and Actions secret setup](docs/api-keys.md#set-the-keys-in-github-actions) · [State setup](docs/state-setup.md)
3. In **Actions → Deploy to Roblox → Run workflow**, enter an exact key from `environments` in your Rivet config, such as `staging` or `live`. GitHub’s manual form takes the name as text. Rivet validates it before provisioning. The same selection goes to both actions. GitHub environment approvals are optional.
4. To retry deployment, rerun the failed deploy job. It downloads the same artifact from that workflow run. The example groups runs by environment name. If two names target the same universe, give those runs the same concurrency group.

### Apply configuration without publishing

Preview this command with `rivet plan --env production --settings-only`. This checks the listing, media, and game settings using the same scope as `apply`.

Run `rivet apply --env production` to update the experience listing, translations, social links, artwork, and game or place settings. This command needs no built place file. It leaves products, passes, badges, and the generated Luau module alone. Use `--accept-private-server-price` to approve a change to an existing private-server price.

Rivet saves the last successfully applied universe and place fields, and deploy also saves managed catalog fields. Each run compares its desired fields with the saved values and checks live Roblox values for drift. Matching fields skip the update. Omitted fields stay unmanaged, and artwork awaiting moderation is checked on later runs.

For place files, deploy compares the SHA-256 with the digest saved for the **currently published Roblox version of that place**. Renaming a file with identical bytes still skips the upload. A first deployment or an untracked Studio publication triggers an upload. Only places uploaded by that release get backups and rollback entries. When all selected builds are already live, deploy applies outstanding settings and finishes without a release, backup, or server restart. Use `publish` when you explicitly want a fresh publication of identical bytes.

### Version history, rollback and optional file backups

Place rollback works with the default configuration on local, S3 and Gist state. Before the first upload, Rivet checkpoints the current **published** Roblox version for each target in `previous_versions`. When Roblox confirms an upload, Rivet saves its new revision in `versions`. Immediately before each upload, Rivet also records the highest published revision visible in history. Recovery uses this number to exclude builds that already existed when an older revision was live. Ambiguous live history stops publication. A first-ever publish records a null predecessor. Unpublished Studio saves do not become rollback targets.

For an independent copy of the predecessor files, enable backups in the environment:

```yaml
environments:
  production:
    universeId: "123"
    places: { lobby: { placeId: "456" } }
    backup:
      beforePublish: true
      directory: dist/rivet-backups
```

With file backups enabled, Rivet also downloads the numbered files and writes a manifest under `<directory>/<universe>/<release>/`. A failed required download or ambiguous history stops publication. With either setting Rivet rechecks each pending place for external publications. A separate publisher can still change a place between that check and Roblox accepting the upload.

Every publish needs history access (`universe.place:read`) in addition to its publishing permissions. File backups and version-based restores also need `legacy-asset:manage` for numbered downloads. CI can retain the optional backup directory as an artifact. [Key setup for rollback](docs/api-keys.md#permissions-for-publishing-and-rollback) · [Roblox place history](https://create.roblox.com/docs/cloud/reference/features/places.md) · [Versioned asset downloads](https://create.roblox.com/docs/cloud/reference/features/assets.md)

```sh
rivet rollback RELEASE --env production                 # Publish the versions from RELEASE
rivet rollback RELEASE --before --env production        # Restore the versions RELEASE replaced
rivet rollback RELEASE --place lobby --env production   # Restore just one place
```

A clean runner with the same state can roll back without the original build or a retained backup. In a live test, the Roblox `versions:rollback` endpoint created a revision with the selected contents, while the previously published version stayed live. Rivet fetches each selected version from Roblox into temporary staging, republishes it, and records the newly confirmed revision. When the original release had file backups, Rivet also verifies the predecessor against its recorded download digest. Older releases recorded predecessors only with file backups enabled. Use `--place` to limit a restore to places with a known predecessor.

If Studio publishes a pending place after Rivet records its predecessor, Rivet stops before overwriting it. Run `rivet recover --env production` to inspect the unfinished release. After reviewing it, `rivet recover close RELEASE --env production --apply` keeps the completed portion and releases the remaining targets. Closing checks known Roblox operations and requires you to resolve uncertain uploads or restarts first. The historical record keeps every target and marks the release `closed_early`. Rollback of a closed release selects only places Rivet confirmed. The next deployment captures fresh predecessors.

## Configure a project

Use `rivet --config config/game.toml init --universe-id 123 --place-id 456` to initialize a custom path. Its extension selects the format. With the default location, `init` writes YAML unless you supply `--format`.

Use `rivet.yaml`, `rivet.toml`, `rivet.json`, or `rivet.luau`. Supply `--config PATH` when using another filename. Luau configs return a table and can use ordinary Luau expressions. The Luau starter references a versioned type module. Includes support mixed formats, resolve from the including file, and reject duplicate resource keys. Asset and place paths resolve from the main config directory. An environment overlays shared fields by key and replaces declared lists and social links.

### Editor completion

`init` installs the editor file beside the config under `rivet-editor/v0.4.0/`. Relative references work in nested project directories and fresh checkouts. The CLI bundles these files, so initialization and completion work offline with the language service installed. The editor version follows the CLI release. `schemaVersion: 1` selects the config format.

| Format | Editor support | Association in the config |
| --- | --- | --- |
| YAML | Red Hat YAML | First line `# yaml-language-server: $schema=./rivet-editor/v0.4.0/rivet.schema.json` |
| JSON | VS Code JSON language support | Root property `"$schema": "./rivet-editor/v0.4.0/rivet.schema.json"` |
| TOML | Taplo / Even Better TOML | First line `#:schema ./rivet-editor/v0.4.0/rivet.schema.json` |
| Luau | Luau Language Server with filesystem module resolution | `type Config = typeof(require("./rivet-editor/v0.4.0/config"))`, then `local config: Config = { ... }` and `return config` |

For an existing project or a config include, copy the [JSON Schema](schemas/v0.4.0/rivet.schema.json) or [Luau module](schemas/v0.4.0/config.luau) into the versioned directory, then use the association above with a path relative to that config file. The same schema handles shared definitions, include fragments and partial environment overrides. Rivet validates the merged environment when you run the CLI. The Luau reference is inside a type annotation, so evaluating the config needs no runtime module loader.

Rivet adds the exact generated module path for each environment to `.gitignore`. If an earlier version added a broad rule such as `/src/*.luau`, generate the modules for your environments and remove that rule if it was only intended for Rivet.

```yaml
schemaVersion: 1
include: [shop/products.yaml]
startPlace: lobby
codegen:
  path: src/shared/deployment.luau
places:
  lobby:
    file: "dist/{env}/lobby.rbxl"
    serverSize: 30
    icon: art/icon.png
    gallery:
      - file: art/gallery.png
        altText: Players exploring the lobby
listing:
  name: Island Run
  description: Race across the islands.
  genre: Adventure
  socialLinks:
    discord: { title: Community, uri: "https://discord.gg/your-community" }
  translations:
    fr: { name: Course des îles, description: Traversez les îles. }
  homeThumbnails:
    - file: art/home.png
    # An already approved trailer can also be referenced with videoAssetId.
settings:
  devices: [desktop, mobile, tablet]
  voiceChat: false
  restartAfterPublish: false
gamePasses:
  vip: { name: VIP, price: 100 }
badges:
  welcome: { name: Welcome, enabled: true, icon: art/welcome.png }
environments:
  production:
    universeId: "123"
    places: { lobby: { placeId: "456" } }
    subscriptions: { club: "EXP-your-subscription" }
  staging:
    universeId: "789"
    places: { lobby: { placeId: "987" } }
    listing: { titlePrefix: "[STAGING]" }
```

An included `shop/products.yaml` can contain:

```yaml
products:
  coins100:
    name: 100 Coins
    price: 25
    translations:
      fr: { name: 100 pièces }
```

| Resource | Behavior |
| --- | --- |
| Shop items | Configure name, description, local icon, price, managed pricing, and pass trials. Use `discover pass`, `discover product`, or `discover badge` to review a catalog, then `adopt product coins100 12345` to bind an existing ID. A matching name prompts adoption. |
| Renames and removal | Set `movedFrom: oldKey` to retain the Roblox ID through a rename. Removing the whole declaration leaves the Roblox item and its sale status alone, retains its binding, and omits its key from the next generated module. |
| Badges | Rivet reads the free quota, reports the expected cost, and passes it to Roblox. Paid creates require a per-run `--badge-budget ROBUX`. |
| Listing art | Icons and ordered detail-page gallery images come from local files. Home active images and existing video references use the separate personalization API. Pending replacements leave the current set live until a later apply. A declared gallery and social-links map own their respective complete lists. [Roblox media guide](https://create.roblox.com/docs/cloud/guides/experience-icons-and-thumbnails) |
| Locale and genre | Declare translated listing and catalog text or icons by language code. Enable the desired languages in Creator Dashboard. Genre and subgenre differences are reported with a dashboard link. Visibility is informational. |
| Servers | Set a default `settings.serverSize` or an override per place. A change to an existing private-server price requires `--accept-private-server-price`. Use `rivet restart --env production` explicitly or enable a restart after every targeted place succeeds. |

### Product and game pass prices

`provision` reserves new products and passes off sale. On `deploy`, an item with a Robux `price` goes on sale at that price. Keep the item declared and omit its price to take it off sale and retain its ID in `deployment.luau`. Restoring the price puts the same item back on sale. Badge activation uses `enabled`.

Rivet uses the price after merging the selected environment. An override that only changes the name inherits the shared price. To sell only in production across all config formats, declare the item without a shared price and set `price` under `environments.production.products` or `environments.production.gamePasses`. YAML and JSON also accept `price: null` to clear an inherited price.

When upgrading from 0.2, remove `onSale` and `retired` from config. Keep a price for items you want on sale. Remove the effective price for paused or retired items. Review previously unflagged items as well. Deploy will put priced items on sale and take unpriced items off sale. Update your editor association to v0.4.0 and use `rivet plan` for each environment before deploying.

Public badge discovery can hide disabled badges. Rivet checks a known badge ID against its awarding universe, including during adoption. After an uncertain creation, check the experience in Creator Dashboard. Adopt the ID if present. If you verified its absence, run `rivet recover clear-create badge KEY --checked-dashboard --apply`. [Roblox badge privacy](https://devforum.roblox.com/t/improvements-to-badge-privacy/3098281)

For Luau configuration, an empty table clears an inherited list in `devices`, `gallery`, or `homeThumbnails`. An empty `socialLinks` table clears the owned social-links map.

Codegen includes `environment`, `version`, `commitHash`, `universeId`, `places`, `gamePasses`, `products`, `badges`, and `subscriptions`. `rivet generate` works from saved state. Set `--version` for a CI release. Otherwise Rivet uses an exact Git tag, a version already selected for the same commit, or a development version. Include `{env}` in the output path or use separate checkouts when builds run concurrently.

## State and recovery

For setup steps, credentials and GitHub Actions examples, follow the guide for [local disk](docs/state-setup.md#local-disk), [S3-compatible buckets](docs/state-setup.md#s3-compatible-bucket), or [GitHub Gist](docs/state-setup.md#github-gist).

Local state is the default and lives under `.rivet/universes/<id>/`. A fresh runner needs access to the saved state. Choose S3 or a Gist for shared checkpoints and release history. Set the backend in the shared config or in an environment override. Rivet uses the declared universe and place IDs on every backend.

```yaml
state:
  backend: s3
  bucket: my-rivet-state
  region: us-east-1
  prefix: island-run
  # endpoint: https://your-s3-compatible-endpoint
```

The existing `state.bucket` syntax also selects S3. Use the AWS credential chain and a bucket supporting conditional writes. Grant get, put and delete under the selected prefix. For an abandoned S3 lock, verify that its runner has stopped before removing `<prefix>/universes/<id>/lock`.

```yaml
state:
  backend: gist
  # gistId: "..."   # Or supply RIVET_GIST_ID in the environment.
```

Use a GitHub token with Gist write access in `RIVET_GIST_TOKEN`. Run `rivet state init-gist` once to create a secret Gist and print the configuration, or use an existing Gist you own. A secret Gist is readable by anyone with the URL. For Actions, store the token as a secret. The same Gist can hold multiple universes. The embedded Git client commits metadata checkpoints and acquires per-universe locks with non-forced pushes. Place files and generated modules stay outside the Gist. [GitHub Gist visibility](https://docs.github.com/en/get-started/writing-on-github/editing-and-sharing-content-with-gists/creating-gists#about-gists)

If a Gist runner dies, the next command reports the lock owner. After verifying that the old process stopped, run `rivet state unlock-gist --env production --owner UUID`. Rivet checks that exact owner before releasing the lock.

### Upgrade or move state

For automated recovery of interrupted dev and staging deployments, see [Upload recovery](docs/upload-recovery.md). It is disabled unless the caller opts in.

Rivet reads state schemas 1 through 8, including v0.1.0 archived place files. The next checkpoint writes schema 8. New releases record the originating command, place selection, build path, explicit deployment version and upload rejection status. Upgrade every writer that shares the store, including CI, before publishing with this build.

```sh
rivet state migrate --env production --from-config old.yaml --to-config new.yaml
```

Both configs must bind the same universe. Migration locks both stores, requires saved source state with no unfinished operations, and verifies the destination. An interrupted transfer can be retried. Between local and S3 stores, historical release objects are copied by digest. A Gist accepts metadata only. If legacy releases reference archives, add `--history-only` to explicitly leave those files in their original location. Keep the old store and config to replay them. The migrated release records still contain the Roblox versions for online rollback.

### Recover an interrupted run

After Roblox explicitly rejects an upload, a newer `deploy --version` can replace the failed deployment in the same universe. Both versions must use SemVer. For example, `0.0.0-dev.100+abc` supersedes `0.0.0-dev.87+def`. Changing only the metadata after `+` leaves precedence unchanged.

Rivet checks the same target selection, the saved place IDs and live history. No place may have succeeded, no operation may be outstanding and no restart may have started. Rivet retains the rejected release in history with `closed_early` and uploads only the new build. An uncertain upload, partial success, or changed live place still requires recovery. The rule applies only to `deploy`.

For an older single-place checkpoint without a saved version or outcome, first verify a terminal rejection in the original deploy log. For that deploy only, set `RIVET_LEGACY_REJECTED_DEPLOY` to the rejected version followed by `@` and the SHA-256 of the rejected place file. Use the digest of the file inside the artifact. This supplies the missing evidence for one exact file. All other safety checks still apply. Leave it unset if the outcome is uncertain.

Run `rivet recover --env production` to inspect the latest saved checkpoints. The report lists uncertain catalog and artwork submissions, the status of each place in an unfinished release, and any outstanding server restart. Inspection reads local, S3 or Gist state without taking a writer lock. For an outstanding upload it also checks Roblox using the environment's API key. A running deployment can update the state after you read it.

For an interrupted `deploy` or `publish`, rerun the original command with the same environment and targets. Rivet polls saved operation IDs. If an ID was lost or its status cannot be read, Rivet checks the current published version against the pre-upload checkpoint. It downloads a newer live version, matches its SHA-256 to the saved build, and rechecks that the same version is still live. A match is saved under the writer lock. Rivet then continues with the remaining places. Only places still awaiting upload need their original build files.

If the build has not appeared yet, Rivet checks again after one and two seconds. If verification is inconclusive or a different build has superseded this one, the command exits with code **4** and `recovery_required`. The uncertain checkpoint remains available for `rivet recover`. Recovery prints the original selection and lets an operator review historical matches. Selecting an action previews it. Add `--apply` to recheck the state and record the decision.

Checkpoints created before schema 6 lack the per-upload version boundary. A saved Roblox operation can still confirm its own publication. An uncertain submission without that boundary requires operator review before retrying.

Older checkpoints with an ambiguous original command resume through `publish`. Run `deploy` afterward to apply the current configuration. Once a release is complete, a fresh `publish` requests another publication. Use `deploy` for CI jobs that may rerun after the release has already finished.

| Checkpoint | Recovery action |
| --- | --- |
| Uncertain product or pass creation | Review the catalog and adopt the existing ID if found. After verifying absence, preview `rivet recover clear-create product KEY --confirmed-absent` (or use `pass`). Applying checks the catalog again before clearing the checkpoint. |
| Uncertain badge creation | Check Creator Dashboard, including disabled badges. If absent, use `rivet recover clear-create badge KEY --checked-dashboard`. |
| Artwork submission outcome unknown | Check the image or Home thumbnail in Creator Dashboard. Preview `rivet recover artwork CHECKPOINT --id ID` to select the uploaded image asset or an approved Home thumbnail from this universe. If you verified the upload created nothing, select `--confirmed-absent` instead. Add `--apply` to record the choice. Other artwork and place publication can proceed on rerun. |
| Upload outcome unknown | Run `rivet recover` to check the operation and published versions. Use `rivet recover upload RELEASE PLACE --version NUMBER` for a matching publication, or supply `--operation operations/ID` for a completed operation. Applying either action verifies the published version is newer than the checkpoint and compares the downloaded bytes with the saved build digest. A pending operation can be checked again later. Use `--retry` after verifying failure. |
| Restart outcome unknown | Verify the restart, then use `rivet recover ack-restart RELEASE`. Resuming can then finish the release. |
| Stop a partial release | Use `rivet recover close RELEASE`. Applying checks outstanding Roblox operations, retains confirmed versions, and closes the release once outstanding work is resolved. |

When Rivet saved the operation ID, recovery reports Roblox's published revision, pending status or terminal failure. If the operation ID is missing or cannot be verified, Rivet reads published history and compares the SHA-256 of numbered downloads above the highest published revision observed just before that upload against the build digest. It checks the live revision first, followed by superseded publications, and keeps the downloaded bytes in memory. An identical digest establishes that the build was published, even if a different writer uploaded it. An empty history, a digest mismatch, or missing read access leaves the outcome uncertain. Only a confirmed terminal failure establishes that the operation failed. Inspection never resubmits a place or writes a checkpoint. The fallback requires `universe.place:read` for history and `legacy-asset:manage` for numbered downloads. [Roblox key setup](docs/api-keys.md#permissions-for-publishing-and-rollback) · [Place history](https://create.roblox.com/docs/cloud/reference/features/places.md) | [Versioned asset downloads](https://create.roblox.com/docs/cloud/reference/features/assets.md)

For example, these commands inspect a production release, preview closing it, then explicitly apply that decision.

```sh
rivet recover --env production
rivet recover close RELEASE --env production
rivet recover close RELEASE --env production --apply
```

The previous top-level `clear-create`, `recover-publish`, and `close-release` commands have moved under `recover`. Update scripts to select an action and pass `--apply` when they intend to change state.

## Build and verify

```sh
cargo build --locked
cargo test --locked
python tests/workflow.py --binary target/debug/rivet
```

On Windows the executable is `target/debug/rivet.exe`. The acceptance tests use temporary projects and a loopback HTTP fixture. Tagging the version declared in Cargo.toml as `vX.Y.Z` runs native builds, tests the packaged executable on each platform, and publishes the Rokit archives and SHA-256 checksums to GitHub Releases.
