# Rivet GitHub Actions

Use these steps from your own GitHub Actions workflows. Install the Rivet CLI on each runner first. Each step uses the binary on `PATH`, the project's Rivet configuration, and the credentials supplied by the calling job. The game repository controls triggers, builds, artifact transfer, approvals and concurrency.

| Action | Purpose | Additional inputs |
| --- | --- | --- |
| `ur-lucky/rivet/actions/provision@actions-v0.1.0` | Reserve catalog IDs and write the generated module at the configured path. | `version`, `badge-budget` |
| `ur-lucky/rivet/actions/deploy@actions-v0.1.0` | Reconcile the environment and deploy the selected place files. | `place`, `file`, `version`, `badge-budget`, `accept-private-server-price` |
| `ur-lucky/rivet/actions/publish@actions-v0.1.0` | Publish externally built place files directly. | `place`, `file` |
| `ur-lucky/rivet/actions/rollback@actions-v0.1.0` | Restore the specified Rivet release. | `release` (required), `place`, `before` |

### A deploy step

In a job that checks out your project, installs its toolchain and produces or downloads its place build, add this step. Replace the environment, target, artifact path and secret name with your project's values.

```yaml
- name: Deploy place
  id: ship
  uses: ur-lucky/rivet/actions/deploy@actions-v0.1.0
  with:
    environment: staging
    place: lobby
    file: dist/lobby.rbxl
  env:
    ROBLOX_API_KEY: ${{ secrets.STAGING_ROBLOX_KEY }}
```

If your project uses Rokit, pin a released Rivet CLI in the project's `rokit.toml`. Run `actions/checkout` followed by `paradoxum-games/setup-rokit@v3` before using the Rivet steps. Other installers work if they put `rivet` on `PATH`. Pin the action reference independently from the CLI version. A full action commit SHA also works. [Rokit setup](https://github.com/paradoxum-games/setup-rokit)

### Inputs and credentials

- **`environment`** is required on every action. It selects a named Rivet environment. Set the GitHub job's own `environment:` separately when you want deployment approvals or environment secrets.
- **`working-directory`** defaults to the checked-out workspace. Use it for games in a subdirectory. **`config`** accepts an explicit Rivet configuration path. Relative `config` and explicit `file` inputs resolve from the working directory. Build paths declared in Rivet config resolve from the config directory.
- **`place`** selects one configured place. Omit it for the CLI's default target set. **`file`** overrides the configured build for a single target. Omit it to use config-defined build paths.
- **`version`** is the game version used for code generation. **`badge-budget`** is an optional Robux budget. **`accept-private-server-price`** and **`before`** default to `false`. Rollback's **`release`** takes the Rivet release ID produced by an earlier deployment or publication.
- Rivet reads `RIVET_API_KEY_<ENV>` or `ROBLOX_API_KEY` from the step environment. Configure the chosen state backend through normal CLI configuration and environment variables. Provide AWS credentials for S3, or, with a Gist-capable CLI, `RIVET_GIST_TOKEN` and the configured Gist ID. Jobs that provision, publish or restore the same universe must see the same state. On ephemeral runners, use a shared backend or arrange persistent local state yourself.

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

The action runs on a GitHub runner that supports Node 24 and has a native Rivet CLI for its OS and architecture. Provision automatically selects the reservation flag required by Rivet 0.1.0. Gist state, version-history rollback with `before: true`, and automatic lost-upload recovery require a CLI that implements those features. The action tag versions the GitHub integration separately from Rivet itself.
