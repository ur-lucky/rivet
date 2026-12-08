# Set up Rivet state

Choose one backend per Roblox universe. State contains catalog ID bindings, unfinished operations and release history. Point every writer for the same universe at the same store, including laptops and CI runners. The universe and place IDs always come from the game config.

| Backend | Use it when | What a fresh runner needs |
| --- | --- | --- |
| [Local disk](#local-disk) | One machine owns deployments | The saved state directory from that machine |
| [S3-compatible bucket](#s3-compatible-bucket) | You have AWS or another S3-compatible provider | Bucket settings and credentials for the state prefix |
| [GitHub Gist](#github-gist) | You want shared state using a GitHub account | The Gist ID and a token with Gist write access |

## Install Rivet and initialize the game

These examples use Rivet **0.3.0**. From your game project, install the released CLI with Rokit and commit the updated `rokit.toml`.

```sh
rokit add ur-lucky/rivet@0.3.0
rivet --version
rivet state --help
```

**GitHub-hosted runners.** Check out the game and run `paradoxum-games/setup-rokit@v3` in each job that uses Rivet. It installs the prebuilt tools selected by the game’s manifest. The [deploy workflow](../examples/github-actions/deploy.yml) uses the versioned provisioning and deployment actions. On a self-hosted runner you can also install the CLI on the service account’s PATH. [Rivet releases](https://github.com/ur-lucky/rivet/releases)

In the **game project**, initialize a new config once. Replace the example IDs with an existing universe and its start place. If the game already has a Rivet config, keep it. If it already has saved state, follow [Move existing state](#move-existing-state) before switching backends.

```sh
rivet init --env production --universe-id 123 --place-id 456 --file dist/main.rbxl
```

This creates `rivet.yaml` with the place ID and external build path together under `environments.production.places.main`. Commit the adjacent versioned `rivet-editor/` directory for editor completion on other machines. Each `state:` block below can go at the top level of that file as a shared default, or inside the existing `environments.production` mapping for a production-only choice.

All three setups use the same connection check:

```sh
rivet releases --env production
```

On a new store the response has `"releases": []` and `"active": null`. For an existing deployment, look for a known release ID. This command reads a state snapshot and can run while a writer holds the lock. For provisioning or publishing, set `RIVET_API_KEY` to a Roblox Open Cloud key with access to the experiences you deploy and the operations you use. For example, in PowerShell:

```powershell
$env:RIVET_API_KEY = [System.Net.NetworkCredential]::new('', (Read-Host 'Roblox Open Cloud key' -AsSecureString)).Password
```

## Roblox API keys

Set `RIVET_API_KEY` once for all environments and state backends. The `--env` option selects the configured universe and places. Roblox operations require a nonblank `RIVET_API_KEY` even when a separate read key is configured.

**Two keys.** Restrict the primary key to the experiences you deploy wherever Roblox supports targeting. Give it the publish, catalog, and other permissions your configuration uses, including `legacy-asset:manage` if Rivet downloads numbered place files. Create a separate user-owned key with only `universe:read` and `universe.place:read`. In its **universe** section, leave **Restrict by Experience** off and supply it as `RIVET_READ_API_KEY`. Rivet sends this key only for universe details, place details, and published version history. The primary key handles the upload, operation polling, numbered file downloads, and experience changes.

**One key.** Omit `RIVET_READ_API_KEY`. Give the primary key the read and deployment permissions needed for your commands. Roblox required all-resource access for `universe.place:read` on the disposable place's history endpoint. The Dashboard applies **Restrict by Experience** to the whole **universe** section, so turning it off can also broaden a publish grant on that key. The two-key setup lets you restrict publication to your selected experiences. [Roblox scope reference](https://create.roblox.com/docs/cloud/reference/scopes) | [Place history](https://create.roblox.com/docs/cloud/reference/features/places.md)

In GitHub Actions, create `RIVET_API_KEY` as a repository secret so every deployment job can use it. For split-key mode, also create `RIVET_READ_API_KEY`. Install the project’s pinned CLI and pass the secrets to the Rivet step. For a single-key deployment, omit the second line under `env`. For local use, set the same environment variables in your shell.

```yaml
- uses: ur-lucky/rivet/actions/deploy@actions-v0.1.0
  with:
    environment: production
  env:
    RIVET_API_KEY: ${{ secrets.RIVET_API_KEY }}
    RIVET_READ_API_KEY: ${{ secrets.RIVET_READ_API_KEY }}
```

## Local disk

1. Keep the default by omitting `state`, or explicitly select it:

   ```yaml
   state:
     backend: local
   ```

2. Run `rivet releases --env production` from the game project. On a new project the list is empty. The first writing command takes the local lock and stores its checkpoint in `.rivet/universes/123/state.json` beside the config. No storage credentials are needed.
3. Keep this directory on persistent disk. To move to another machine, finish or stop the writer, copy the universe directory to the same location relative to the new config, and compare the release lists. The directory also holds `objects/` for any v0.1 archived builds.

**With Git.** Rivet automatically adds `/.rivet/` to the project's `.gitignore`. With a single deployment machine you can explicitly track a snapshot after a run, including a failed run that wrote a checkpoint. Substitute the real universe ID:

```sh
git add -f -- .rivet/universes/123/state.json
git commit -m "Save production Rivet state"
```

A clone sees the last committed snapshot once you push it. The lock lives on the machine running Rivet. Two clones can operate independently, and a crash before the next commit can leave the snapshot behind the live game. For GitHub Actions, use a persistent single-writer checkout or use S3 or Gist for checkpoints shared across runners. On a self-hosted runner, keep the state outside any checkout-cleanup step or restore it beside the config after checkout.

## S3-compatible bucket

1. Create a private, general-purpose bucket in your chosen region. Pick an application prefix, such as `island-run`. For another S3 provider, get its HTTPS S3 API endpoint and region. The provider must implement conditional object creation with `If-None-Match: *`, which Rivet uses to acquire the universe lock. [Create an S3 bucket](https://docs.aws.amazon.com/AmazonS3/latest/userguide/create-bucket-overview.html) · [S3 conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html)
2. Grant the deployment identity access. On AWS, this example policy covers one universe in a dedicated state bucket. Substitute **your bucket, prefix and universe ID**. Bucket listing lets S3 return a 404 for a new state object. Deletion is scoped to the lock. [S3 permissions for missing objects](https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html)

   ```json
   {
     "Version": "2012-10-17",
     "Statement": [
       {
         "Effect": "Allow",
         "Action": "s3:ListBucket",
         "Resource": "arn:aws:s3:::example-rivet-state"
       },
       {
         "Effect": "Allow",
         "Action": ["s3:GetObject", "s3:PutObject"],
         "Resource": "arn:aws:s3:::example-rivet-state/island-run/universes/123/*"
       },
       {
         "Effect": "Allow",
         "Action": "s3:DeleteObject",
         "Resource": "arn:aws:s3:::example-rivet-state/island-run/universes/123/lock"
       }
     ]
   }
   ```

3. Add the storage settings to the game config. The region in this example is the bucket region. For AWS, omit `endpoint`. For an S3-compatible service, uncomment it and use the provider's endpoint.

   ```yaml
   state:
     backend: s3
     bucket: example-rivet-state
     region: us-east-1
     prefix: island-run
     # endpoint: https://s3.example.com
   ```

4. Supply credentials. If you have a signed-in AWS CLI v2 profile named `rivet`, this PowerShell snippet exports its credentials into the current session. For a compatible provider, set `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` from its credentials instead. Set `AWS_SESSION_TOKEN` when using temporary credentials. [AWS CLI credential export](https://docs.aws.amazon.com/cli/latest/reference/configure/export-credentials.html)

   ```powershell
   $credentials = aws configure export-credentials --profile rivet --format process | ConvertFrom-Json
   $env:AWS_ACCESS_KEY_ID = $credentials.AccessKeyId
   $env:AWS_SECRET_ACCESS_KEY = $credentials.SecretAccessKey
   $env:AWS_SESSION_TOKEN = $credentials.SessionToken
   ```

5. Run `rivet releases --env production`. This checks read access. A writing command such as `provision` acquires and releases `island-run/universes/123/lock`. After provisioning, the metadata object is `island-run/universes/123/state.json`. If an interrupted runner leaves a lock, verify that the writer has stopped before deleting that specific lock object.

**GitHub Actions on AWS.** Configure a GitHub OIDC identity provider and an IAM role with the policy above. Restrict its trust to your game repository and deployment environment. In the deployment job, set `permissions: { contents: read, id-token: write }`. Save the role ARN in an Actions variable named `RIVET_AWS_ROLE_ARN` and run this step before Rivet. For a compatible provider using access keys, map its credentials to the AWS environment variables in step 4 using Actions secrets. [GitHub OIDC for AWS](https://docs.github.com/en/actions/how-tos/secure-your-work/security-harden-deployments/oidc-in-aws) · [AWS credentials action](https://github.com/aws-actions/configure-aws-credentials)

```yaml
- name: Authenticate Rivet to AWS
  uses: aws-actions/configure-aws-credentials@v6.3.2
  with:
    role-to-assume: ${{ vars.RIVET_AWS_ROLE_ARN }}
    aws-region: us-east-1
```

## GitHub Gist

1. Sign in as the GitHub user who will own the state. Under **Settings → Developer settings → Personal access tokens → Tokens (classic)**, generate a token with the `gist` scope. Set it as `RIVET_GIST_TOKEN` in your shell. A secret Gist is readable by anyone with its URL, so keep its ID in an environment variable when the game config is public. [GitHub token setup](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) · [Gist visibility](https://docs.github.com/en/get-started/writing-on-github/editing-and-sharing-content-with-gists/creating-gists#about-gists)

   ```powershell
   $env:RIVET_GIST_TOKEN = [System.Net.NetworkCredential]::new('', (Read-Host 'GitHub Gist token' -AsSecureString)).Password
   ```

2. Create a secret Gist once with `rivet state init-gist`. It prints a `state:` block with a `gistId`. To use an existing Gist you own, take the hexadecimal ID from the end of its URL and skip creation. Set the ID on every machine that will use this state:

   ```powershell
   $env:RIVET_GIST_ID = Read-Host 'Gist ID'
   ```

3. Add the following block. Alternatively, use the full block printed by `init-gist` to bind the ID in config.

   ```yaml
   state:
     backend: gist
   ```

4. Run `rivet releases --env production`. This checks Git read access. The first writing command also checks push access when it acquires the remote lock. After the first saved checkpoint, the Gist contains `state-123.json`. Several universes may share one Gist. If a runner dies while holding the lock, verify it has stopped, then run `rivet state unlock-gist --env production --owner OWNER_UUID` using the owner reported by Rivet.

**GitHub Actions.** In the game repository, use the shared `RIVET_API_KEY` repository secret. Add `RIVET_GIST_TOKEN` and `RIVET_GIST_ID` as secrets for the jobs that use that Gist. Add these fields to the job that runs Rivet. GitHub's automatic `GITHUB_TOKEN` is scoped to the workflow repository. [GitHub Actions token permissions](https://docs.github.com/en/actions/concepts/security/github_token)

```yaml
environment: production
env:
  RIVET_GIST_TOKEN: ${{ secrets.RIVET_GIST_TOKEN }}
  RIVET_GIST_ID: ${{ secrets.RIVET_GIST_ID }}
  RIVET_API_KEY: ${{ secrets.RIVET_API_KEY }}
```

For a complete build and deploy on separate GitHub-hosted runners, follow the [first GitHub Actions deployment](../README.md#first-github-actions-deployment).

## Deploy, back up and roll back

For a configuration change, preview it with `rivet plan --env production --settings-only` and run `rivet apply --env production`. Planning reads a snapshot on every backend, including while another runner holds the lock. It applies listing, media and game settings on any backend without a place build, publication, backup or restart. A normal deploy also skips selected place builds already recorded at their current live versions.

The commands are the same on every backend. From the game project, run `rivet provision --env production --version 1.4.0`, then run your external build to produce `dist/main.rbxl`. In Actions, give Rivet jobs the shared `RIVET_API_KEY` secret and the credentials for the selected backend. Retain the finished place as a build artifact so an approved job or a retry can use the same bytes.

```sh
rivet deploy --env production --place main --file dist/main.rbxl
rivet releases --env production
```

By default Rivet records each place's previous and newly published Roblox versions in state. Both rollback commands work on a fresh runner with that state and Roblox access. Ordinary deployments use the version history without downloading predecessor files.

To keep independent file backups too, add this block next to the selected `state:` block. Rivet downloads all targeted predecessors before the first upload and writes the files and a manifest under the configured directory.

```yaml
backup:
  beforePublish: true
  directory: dist/rivet-backups
```

The backup directory lives on the machine running Rivet, including when state uses S3 or Gist. On a hosted runner, add a step after deployment to retain the files. This step can also run after a failed deployment. A runner lost before artifact upload can leave only the version references in shared state. The Roblox key needs `universe.place:read` for history and `legacy-asset:manage` for versioned downloads, in addition to its publishing access. [GitHub artifact retention](https://docs.github.com/en/actions/tutorials/store-and-share-data#configuring-a-custom-artifact-retention-period) · [Roblox place history](https://create.roblox.com/docs/cloud/reference/features/places.md) · [Roblox asset downloads](https://create.roblox.com/docs/cloud/reference/features/assets.md)

```yaml
- name: Retain pre-publish place backups
  if: always()
  uses: actions/upload-artifact@v4
  with:
    name: rivet-backups-${{ github.run_id }}-${{ github.run_attempt }}
    path: dist/rivet-backups/
    retention-days: 30
    if-no-files-found: ignore
```

Pick the **Rivet release ID** from `rivet releases`. To restore the release's own published versions, run `rivet rollback RELEASE_ID --env production`. To undo that release, run `rivet rollback RELEASE_ID --before --env production`. The latter requires a recorded predecessor for each selected place. Add `--place main` to restore one place. Both commands publish a new Roblox version. Use the same Actions concurrency group for deploy and rollback jobs targeting one universe, with `cancel-in-progress: false`. [Rivet recovery commands](../README.md#state-and-recovery) · [GitHub Actions concurrency](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-workflow-concurrency)

On any backend, rerun the original `deploy` or `publish` command after an interrupted upload. Rivet can verify the live build using saved state from another runner. Keep the build files for the remaining places. If the command exits with code 4 (`recovery_required`), run `rivet recover --env production` to inspect the checkpoint. It reads the latest saved state without acquiring the writer lock and checks Roblox for outstanding uploads. The same command on a CI runner prints the available actions. Add `--apply` to the selected action to change the checkpoint. [Recovery commands](../README.md#recover-an-interrupted-run)

## Move existing state

Keep the active config and make a copy beside it. Change only the destination backend in the copy. Resolve unfinished releases and uncertain catalog or artwork submissions, and make both stores' credentials available to the migration command.

```sh
rivet state migrate --env production --from-config rivet.yaml --to-config rivet.next.yaml
rivet --config rivet.next.yaml releases --env production
```

Compare a known release ID and its place versions before switching your jobs to the destination config. Migration preserves the source. For v0.1 archived place files, a Gist can receive the metadata with an explicit `--history-only`. Keep the old store if you need its archived bytes. [Migration details](../README.md#upgrade-or-move-state)
