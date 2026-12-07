# Rivet

Rivet manages Roblox experience infrastructure, generates a typed Luau module with real resource IDs, and publishes the exact place files supplied by your build. It runs as a standalone binary on Windows, Linux, and macOS.

```sh
rokit add ur-lucky/rivet@0.1.0
rivet init --format yaml --env production --universe-id 123 --place-id 456
```

Supply your existing Roblox IDs. Set `RIVET_API_KEY_PRODUCTION` in the shell or CI environment. Rivet looks for `RIVET_API_KEY_<ENV>` first, then `ROBLOX_API_KEY`. Grant access to the target game and the operations used by its configuration. For place publication, Roblox documents a user-owned key with `universe:publish`, including for group-owned games. [Publishing guide](https://create.roblox.com/docs/cloud/guides/usage-place-publishing)

Use the [reusable GitHub Actions](actions/README.md) to provision, deploy, publish, or roll back from your own workflows.

## Release a game

1. Run `rivet plan --env production` to see live catalog, listing, and place differences.
2. Run `rivet provision --env production --reserve-ids --version 1.4.0`. This reserves new IDs, creates new shop items off sale and badges disabled, and writes the ignored Luau module. A normal `provision` also applies the configured settings.
3. Run your project's existing build. Include the generated module wherever your game expects it. Code can now read `deployment.products.coins100` or `deployment.places.lobby.assetId`.
4. Retain the finished artifact in CI and approve it there. Run `rivet deploy --env production --place lobby --file dist/lobby.rbxl` to reconcile the remaining changes and publish. When deploy discovers a new binding, it writes codegen and exits **3** with `build_required`. Repeat the external build before resuming.
5. For publication alone, use `rivet publish --env production --place lobby --file dist/lobby.rbxl`. Both commands also accept the configured place file. Omit `--place` to publish all configured places. An explicit file requires a single target.

Rivet checks the destination universe and place, archives the original bytes by SHA-256, and polls the Roblox operation for its confirmed published version. `rivet releases --env production` prints release IDs, target IDs, digests, and Roblox versions. `rivet rollback <release-id> --env production` republishes the archived files. Catalog reversions use a reviewed config change. Some instance changes require Studio publication under the Roblox Assets API. [Roblox publication limitations](https://create.roblox.com/docs/cloud/guides/usage-place-publishing#limitations)

## Configure a project

Use `rivet.yaml`, `rivet.toml`, `rivet.json`, or `rivet.luau`. Supply `--config PATH` when using another filename. Luau configs return a table and can use ordinary Luau expressions. The Luau starter includes type declarations. Includes support mixed formats, resolve from the including file, and reject duplicate resource keys. Asset and place paths resolve from the main config directory. An environment overlays shared fields by key and replaces declared lists and social links.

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
  vip: { name: VIP, price: 100, onSale: true }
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
    onSale: true
    translations:
      fr: { name: 100 pièces }
```

| Resource | Behavior |
| --- | --- |
| Shop items | Configure name, description, local icon, price, sale status, managed pricing, and pass trials. Use `discover pass`, `discover product`, or `discover badge` to review a catalog, then `adopt product coins100 12345` to bind an existing ID. A matching name prompts adoption. |
| Renames and retirement | Set `movedFrom: oldKey` on the new declaration to migrate each environment's binding. Keep a retired product declared with `retired: true` to take it off sale and preserve its receipt ID in codegen. Removing a declaration leaves the remote item in place. |
| Badges | Rivet reads the free quota, reports the expected cost, and passes it to Roblox. Paid creates require a per-run `--badge-budget ROBUX`. |
| Listing art | Icons and ordered detail-page gallery images come from local files. Home active images and existing video references use the separate personalization API. Pending replacements leave the current set live until a later apply. A declared gallery and social-links map own their respective complete lists. [Roblox media guide](https://create.roblox.com/docs/cloud/guides/experience-icons-and-thumbnails) |
| Locale and genre | Declare translated listing and catalog text or icons by language code. Enable the desired languages in Creator Dashboard. Genre and subgenre differences are reported with a dashboard link. Visibility is informational. |
| Servers | Set a default `settings.serverSize` or an override per place. A change to an existing private-server price requires `--accept-private-server-price`. Use `rivet restart --env production` explicitly or enable a restart after every targeted place succeeds. |

Codegen includes `environment`, `version`, `commitHash`, `universeId`, `places`, `gamePasses`, `products`, `badges`, and `subscriptions`. `rivet generate` works from saved state. Set `--version` for a CI release. Otherwise Rivet uses an exact Git tag, a version already selected for the same commit, or a development version. Include `{env}` in the output path or use separate checkouts when builds run concurrently.

## State and recovery

Local state and archives live in `.rivet/universes/<id>/`. Use a private S3-compatible bucket for shared deployments:

```yaml
state:
  bucket: my-rivet-state
  region: us-east-1
  prefix: island-run
  # endpoint: https://your-s3-compatible-endpoint
```

The backend uses the AWS credential chain. Grant get, put, and delete access under the selected prefix. The bucket must support conditional object creation. Rivet takes one exclusive lock per universe, including during codegen. Local locks release when the process exits. If a process dies holding a remote lock, first verify that its runner has stopped, then remove only the specific `<prefix>/universes/<id>/lock` object. Persist the entire state prefix alongside its archived objects.

Repeat a partial publish with the same files and targets. Confirmed places are skipped and saved operation IDs are polled. For an uncertain creation, use `discover` and `adopt`. If you have verified the creation never happened, use `clear-create product KEY --confirmed-absent`. For an uncertain upload, check Roblox version history and use `recover-publish --place KEY --operation operations/ID`, or `--retry` after establishing the upload failed. For an interrupted restart, verify the servers and acknowledge the outcome with `recover-publish --ack-restart` before resuming.

## Build and verify

```sh
cargo build --locked
cargo test --locked
python tests/workflow.py --binary target/debug/rivet
```

On Windows the executable is `target/debug/rivet.exe`. The acceptance tests use temporary projects and a loopback HTTP fixture. Tagging the version declared in Cargo.toml as `vX.Y.Z` runs native builds, tests the packaged executable on each platform, and publishes the Rokit archives and SHA-256 checksums to GitHub Releases.
