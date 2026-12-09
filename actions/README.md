# Rivet GitHub Actions

Use these steps from your own GitHub Actions workflows. Install the Rivet CLI on each runner first. Each step uses the binary on `PATH`, the project's Rivet configuration, and the credentials supplied by the calling job. The game repository controls triggers, builds, artifact transfer, approvals and concurrency.

| Action | Purpose | Additional inputs |
| --- | --- | --- |
| `ur-lucky/rivet/actions/provision@actions-v0.1.0` | Reserve catalog IDs and write the generated module at the configured path. | `version`, `badge-budget` |
| `ur-lucky/rivet/actions/deploy@actions-v0.1.0` | Reconcile the environment and deploy the selected place files. | `place`, `file`, `version`, `badge-budget`, `accept-private-server-price` |
| `ur-lucky/rivet/actions/publish@actions-v0.1.0` | Publish externally built place files directly. | `place`, `file` |
| `ur-lucky/rivet/actions/rollback@actions-v0.1.0` | Restore the specified Rivet release. | `release` (required), `place`, `before` |

### A deploy step

In a job that checks out your project, installs its toolchain and produces or downloads its place build, add this step. Replace the environment, target and artifact path with your project's values.

```yaml
- name: Deploy place
  id: ship
  uses: ur-lucky/rivet/actions/deploy@actions-v0.1.0
  with:
    environment: staging
    place: lobby
    file: dist/lobby.rbxl
  env:
    RIVET_API_KEY: ${{ secrets.RIVET_API_KEY }}
    RIVET_READ_API_KEY: ${{ secrets.RIVET_READ_API_KEY }} # Optional
```

If your project uses Rokit, run `rokit add ur-lucky/rivet@0.3.0` and commit the updated `rokit.toml`. Run `actions/checkout` followed by `paradoxum-games/setup-rokit@v3` before using the Rivet steps. Other installers work if they put `rivet` on `PATH`. Pin the action reference independently from the CLI version. A full action commit SHA also works. [Complete deploy workflow](../examples/github-actions/deploy.yml) · [Rokit setup](https://github.com/paradoxum-games/setup-rokit)

### Inputs and credentials

- **`environment`** is required on every action. It selects a named Rivet environment. Set the GitHub job's own `environment:` separately when you want deployment approvals or environment secrets.
- **`working-directory`** defaults to the checked-out workspace. Use it for games in a subdirectory. **`config`** accepts an explicit Rivet configuration path. Relative `config` and explicit `file` inputs resolve from the working directory. Build paths declared in Rivet config resolve from the config directory.
- **`place`** selects one configured place. Omit it for the CLI's default target set. **`file`** overrides the configured build for a single target. Omit it to use config-defined build paths.
- **`version`** is the game version used for code generation. **`badge-budget`** is an optional Robux budget. **`accept-private-server-price`** and **`before`** default to `false`. Rollback's **`release`** takes the Rivet release ID produced by an earlier deployment or publication.
- Every job targeting a universe must share its state. Supply the configured Gist ID and `RIVET_GIST_TOKEN` for Gist, or the credentials for your S3-compatible bucket. [State setup](../docs/state-setup.md)

### Roblox API systems and operations

Create a user-owned Open Cloud key in **Creator Dashboard → Credentials**. Under **Access Permissions**, choose **Select API System**, select the experience or creator where offered, and use **Select Operations** to grant the scopes below. A user-owned publishing key can target a group-owned experience when its owner has the required group permissions. [Create an API key](https://create.roblox.com/docs/cloud/auth/api-keys) · [Roblox scope reference](https://create.roblox.com/docs/cloud/reference/scopes.md)

- **One key.** Store it in the GitHub Actions secret `RIVET_API_KEY`. Give it the read operations and the operations your workflow uses. Leave `RIVET_READ_API_KEY` unset. For place history, Rivet’s live test required **Restrict by Experience** to be off on the **universe** system. This also broadens any publish grant on that system.
- **Two keys.** Put `universe:read` and `universe.place:read` on a user-owned `RIVET_READ_API_KEY`, with **Restrict by Experience** off. Rivet uses it for universe details, place details, and published place history. Put the other operations on `RIVET_API_KEY` and select only the target experiences wherever Roblox supports that restriction. The primary key also handles catalog reads, operation polling, and numbered place downloads. Both secret names apply across environments. [Rivet key setup](../docs/state-setup.md#roblox-api-keys)

| What the action does | API system | Operations to select |
| --- | --- | --- |
| Verify the configured universe and place, and read published version history | `universe` | `universe:read`, `universe.place:read` |
| Upload a place and poll until Roblox confirms publication | `universe` | `universe:publish` |
| Download a numbered place version for rollback, a pre-publish file backup, or hash-based recovery after an uncertain upload | `legacy-assets` | `legacy-asset:manage` |

For a place-only release, `publish` uses the reads and publish operation. A version-based `rollback` also downloads the selected version and republishes it. `provision` verifies the destination and needs the catalog permissions for the items it reserves. `deploy` also reconciles the resources declared in the selected environment. [Place publishing](https://create.roblox.com/docs/cloud/guides/usage-place-publishing) · [Place history](https://create.roblox.com/docs/cloud/reference/features/places.md) · [Versioned downloads](https://create.roblox.com/docs/cloud/reference/features/assets.md)

Grant the following on the primary key according to your config.

| Config or feature | API system or scope family | Operations to select |
| --- | --- | --- |
| Developer products, including price and icon | `developer-products` | `developer-product:read`, `developer-product:write` |
| Game passes, including price and icon | `game-passes` | `game-pass:read`, `game-pass:write` |
| Badge creation or updates | Legacy universe badges (`legacy-universe.badge`) | Creating a badge requires `legacy-universe.badge:manage-and-spend-robux`, even within the free quota. For updating an existing badge’s details, `legacy-universe.badge:write` suffices. Rivet also requires a sufficient `badge-budget` for a paid creation. |
| Updating an existing badge icon | Legacy badges (`legacy-badge`) | `legacy-badge:manage` |
| Devices, voice chat, private-server price, social links, or server restarts after publication | `universe` | `universe:write` |
| Place name, description or server capacity, including the start place’s listing copy | `universe` | `universe.place:write` |
| Place icon or detail-page image gallery | `assets` | `asset:read`, `asset:write` |
| Home thumbnails and their active selection | Universe thumbnails (`universe.thumbnail`) | `universe.thumbnail:read`, `universe.thumbnail:write` |
| Translations of names, descriptions or icons | Legacy universes, developer products, game passes or badges | Grant the matching scope for each translated resource: `legacy-universe:manage`, `legacy-developer-product:manage`, `legacy-game-pass:manage`, or `legacy-badge:manage`. |

[Developer products](https://create.roblox.com/docs/cloud/reference/features/developer-products.md) · [Game passes](https://create.roblox.com/docs/cloud/reference/features/game-passes.md) · [Badges](https://create.roblox.com/docs/cloud/reference/features/badges.md) · [Universe settings](https://create.roblox.com/docs/cloud/reference/features/universes.md) · [Experience images](https://create.roblox.com/docs/cloud/guides/experience-icons-and-thumbnails) · [Localization](https://create.roblox.com/docs/cloud/reference/features/localization.md)

### Outputs and retries

Every action exposes `status` and `exit-code`. Deploy, publish and rollback also expose `release-id` when that step completes a release. A successful deploy that only reconciles settings can return an empty ID. A failed step keeps its nonzero exit code so ordinary GitHub failure handling applies.

| Status | Meaning |
| --- | --- |
| `success` | Rivet completed the command. |
| `build_required` (deploy, exit 3) | New bindings require another external build. Run your build and artifact approval process again. |
| `recovery_required` (deploy or publish, exit 4 on supported CLIs) | Inspect the saved checkpoint with `rivet recover` before choosing a recovery action. |
| `failed` | See the CLI error in the step log. |

Reference the completed release as `${{ steps.ship.outputs.release-id }}` in a later step, or expose it as a job output. To display diagnostics after a failed step, use an `if: failure()` condition and check `steps.ship.outputs.status`.

### Compatibility

Use a runner that supports Node 24 and has a native Rivet CLI on `PATH`. The examples use the `actions-v0.1.0` action tag with CLI `v0.3.0`. The [consumer workflow](../.github/workflows/test-actions.yml) exercises provision, deploy, publish, and rollback against a loopback Roblox API fixture.
