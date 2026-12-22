# Rivet GitHub Actions

Use these steps from your own GitHub Actions workflows. Install the Rivet CLI on each runner first. Each step uses the binary on `PATH`, the project's Rivet configuration, and the credentials supplied by the calling job. The game repository controls triggers, builds, artifact transfer, approvals and concurrency.

| Action | Purpose | Additional inputs |
| --- | --- | --- |
| `ur-lucky/rivet/actions/provision@actions-v0.1.0` | Reserve catalog IDs and write the generated module at the configured path. | `version`, `badge-budget` |
| `ur-lucky/rivet/actions/deploy@actions-v0.1.0` | Reconcile the environment and deploy the selected place files. | `place`, `file`, `version`, `badge-budget`, `accept-private-server-price` |
| `ur-lucky/rivet/actions/publish@actions-v0.1.0` | Publish externally built place files directly. | `place`, `file` |
| `ur-lucky/rivet/actions/rollback@actions-v0.1.0` | Restore the specified Rivet release. | `release` (required), `place`, `before` |

Rivet 0.4.0 and the action at `v0.4.0` also support `upload-source`, `retry-upload` and `resume-upload` on deploy. Use [the CLI recovery protocol](../docs/upload-recovery.md) to choose a safe action. Older pins retain their existing inputs.

### A deploy step

In a job that checks out your project, installs its toolchain and produces or downloads its place build, add this step with your environment, place key, and artifact path. Create the Roblox credentials before running it. [API key setup and required permissions](../docs/api-keys.md)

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

If your project uses Rokit, run `rokit add ur-lucky/rivet@0.4.0` and commit the updated `rokit.toml`. Run `actions/checkout` followed by `paradoxum-games/setup-rokit@v3` before using the Rivet steps. Other installers work if they put `rivet` on `PATH`. Pin the action reference independently from the CLI version. A full action commit SHA also works. [Complete deploy workflow](../examples/github-actions/deploy.yml) · [Rokit setup](https://github.com/paradoxum-games/setup-rokit)

### Inputs and credentials

- **`environment`** is required on every action. It selects a named Rivet environment. Set the GitHub job's own `environment:` separately when you want deployment approvals or environment secrets.
- **`working-directory`** defaults to the checked-out workspace. Use it for games in a subdirectory. **`config`** accepts an explicit Rivet configuration path. Relative `config` and explicit `file` inputs resolve from the working directory. Build paths declared in Rivet config resolve from the config directory.
- **`place`** selects one configured place. Omit it for the CLI's default target set. **`file`** overrides the configured build for a single target. Omit it to use config-defined build paths.
- **`version`** is the game version used for code generation. **`badge-budget`** is an optional Robux budget. **`accept-private-server-price`** and **`before`** default to `false`. Rollback's **`release`** takes the Rivet release ID produced by an earlier deployment or publication.
- Every job targeting a universe must share its state. Supply the configured Gist ID and `RIVET_GIST_TOKEN` for Gist, or the credentials for your S3-compatible bucket. [State setup](../docs/state-setup.md)

### Roblox API systems and operations

Use `RIVET_API_KEY` for all four actions. Add `RIVET_READ_API_KEY` to separate universe, place, and history reads from the publishing key. The setup guide lists the Creator Dashboard systems and operations for each feature. [Roblox API key setup](../docs/api-keys.md) · [GitHub Actions secrets](../docs/api-keys.md#set-the-keys-in-github-actions)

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
