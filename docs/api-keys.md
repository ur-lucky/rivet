# Roblox API key setup

Rivet uses a Roblox Open Cloud key to provision IDs, apply configuration, publish places, and roll back releases. The same environment variable names work on a developer machine and in GitHub Actions, with local, S3, or Gist state. Your Rivet config selects the destination universe.

## Create the key in Creator Dashboard

1. Sign in with the Roblox user account that can publish to your target experience. For a group-owned experience, use a user account with the group's publishing permission. [Creator Dashboard credentials](https://create.roblox.com/dashboard/credentials) · [Place publishing guide](https://create.roblox.com/docs/cloud/guides/usage-place-publishing)
2. Create an API key under that user account. In **Access Permissions**, choose **Select API System**, select the target experience or creator where available, and choose **Select Operations**. Use the key setup below and the permissions for the features you deploy.
3. Choose **Save & Generate key** and copy the value when Roblox shows it. Store it in your shell or GitHub Actions secrets as described below. [Roblox API key instructions](https://create.roblox.com/docs/cloud/auth/api-keys)

## Choose one or two keys

| Setup | What to grant |
| --- | --- |
| **One key** | Grant `RIVET_API_KEY` the destination reads and the operations your commands use. Leave `RIVET_READ_API_KEY` unset. |
| **Two keys** | Put only `universe:read` and `universe.place:read` on `RIVET_READ_API_KEY`. Grant `RIVET_API_KEY` the operations your commands use for publishing, downloads, or configured features. Restrict the publishing key to your target experiences wherever the Dashboard allows it. |

Rivet’s live place-history test required **Restrict by Experience** to be off for the **universe** system on the key performing the read. With one key, this also broadens its universe publishing permission. With two keys, only the read key needs that setting. Rivet sends the optional key for universe details, place details, and published version history. The primary key handles catalog reads, upload confirmation, and numbered place downloads. [Roblox scopes and target types](https://create.roblox.com/docs/cloud/reference/scopes.md)

## Permissions for publishing and rollback

| What Rivet does | API system | Operations to select |
| --- | --- | --- |
| Verify the configured universe and place, and read published version history | `universe` | `universe:read`, `universe.place:read` |
| Upload a place and poll until Roblox confirms publication | `universe` | `universe:publish` |
| Download a numbered place version for rollback, a pre-publish file backup, or hash-based recovery after an uncertain upload | `legacy-assets` | `legacy-asset:manage` |

For a place-only release, `publish` uses the reads and publish operation. A version-based `rollback` also downloads the selected version and republishes it. `provision` verifies the destination and needs the catalog permissions for the items it reserves. `deploy` also reconciles the resources declared in the selected environment. [Place publishing](https://create.roblox.com/docs/cloud/guides/usage-place-publishing) · [Place history](https://create.roblox.com/docs/cloud/reference/features/places.md) · [Versioned downloads](https://create.roblox.com/docs/cloud/reference/features/assets.md)

## Permissions for configured features

Grant these operations on `RIVET_API_KEY` for the features your config declares.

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
| Translations of names, descriptions or icons | Legacy universes, developer products, game passes or badges | Use `legacy-universe:manage` for listing translations, `legacy-developer-product:manage` for products, `legacy-game-pass:manage` for passes, and `legacy-badge:manage` for badges. |

Roblox documents these operations by feature. [Developer products](https://create.roblox.com/docs/cloud/reference/features/developer-products.md) · [Game passes](https://create.roblox.com/docs/cloud/reference/features/game-passes.md) · [Badges](https://create.roblox.com/docs/cloud/reference/features/badges.md) · [Universe settings](https://create.roblox.com/docs/cloud/reference/features/universes.md) · [Experience images](https://create.roblox.com/docs/cloud/guides/experience-icons-and-thumbnails) · [Localization](https://create.roblox.com/docs/cloud/reference/features/localization.md)

## Set the keys locally

Rivet looks for `.env` in the working directory and walks up to the first parent directory that contains one. Variables already set in the shell take precedence. Keep the file gitignored.

```dotenv
RIVET_API_KEY="your deployment key"
```

For the two-key setup, add `RIVET_READ_API_KEY` to the same file.

In PowerShell, prompt for the primary key in the shell where you run Rivet. For the two-key setup, run the second line as well.

```powershell
$env:RIVET_API_KEY = [System.Net.NetworkCredential]::new('', (Read-Host 'Rivet deployment key' -AsSecureString)).Password
$env:RIVET_READ_API_KEY = [System.Net.NetworkCredential]::new('', (Read-Host 'Optional Rivet read key' -AsSecureString)).Password
```

In Bash, the equivalent commands prompt without echoing the value or writing it into shell history. Run the second line only for the two-key setup.

```bash
read -rsp 'Rivet deployment key: ' RIVET_API_KEY && export RIVET_API_KEY && printf '\n'
read -rsp 'Rivet read key: ' RIVET_READ_API_KEY && export RIVET_READ_API_KEY && printf '\n'
```

## Set the keys in GitHub Actions

In your game repository, open **Settings → Secrets and variables → Actions → New repository secret**. Add `RIVET_API_KEY` and, for the two-key setup, `RIVET_READ_API_KEY`. Pass the same secrets to each step that runs a Rivet action. The example workflow needs repository secrets during provisioning, before the deploy job starts. [Deploy workflow](../examples/github-actions/deploy.yml)

```yaml
env:
  RIVET_API_KEY: ${{ secrets.RIVET_API_KEY }}
  RIVET_READ_API_KEY: ${{ secrets.RIVET_READ_API_KEY }} # Optional
```

S3 and Gist use separate credentials for state storage. [State backend setup](state-setup.md)
