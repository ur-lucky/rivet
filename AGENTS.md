# Rivet usage for AI agents

Rivet manages Roblox experience configuration and publishes externally built place files. This guide covers the 0.3.0 CLI in this checkout. Run `rivet --version` in the game project to check which binary its toolchain selects. Run game commands from the directory containing `rivet.yaml`, or pass the global `--config PATH` option. Set `--env` explicitly in automation. The CLI default is `dev`.

## Add a product and use it in game code

1. Add a stable key to the game’s config. For example:

   ```yaml
   products:
     coins100:
       name: 100 Coins
       price: 25
   ```

2. Reference `deployment.products.coins100` in the same change. You can write that code before the ID exists. If the product already exists on Roblox, review it with `rivet discover product --env dev` and bind its verified ID with `rivet adopt product coins100 PRODUCT_ID --env dev`.
3. Run `rivet provision --env dev`. Rivet reserves a new product off sale, saves its real ID, and writes `src/shared/deployment.luau` by default. Repeated provisioning reuses the binding. `rivet generate --env dev` recreates the module from saved state and fails on an unresolved key. Rivet never generates a placeholder product ID.
4. Build the place with the game’s existing toolchain. Its project mapping must include the generated module. Commit the config, the consuming code, and the versioned `rivet-editor/` files. The generated deployment module stays gitignored.
5. Run `rivet deploy --env dev --place main` to reconcile the catalog and settings and publish the configured build if it changed. The effective `price` puts the reserved product on sale. Use the project’s actual place key in place of `main`.

For production, provision and build for `production` at the intended game commit. IDs can differ between environments. Retain the finished production artifact through any configured approval and deploy those exact bytes. A fresh runner needs the same universe state as the provisioning job. [Complete GitHub Actions workflow](examples/github-actions/deploy.yml)

## Choose the command by its effects

| Intent | Command | Scope |
| --- | --- | --- |
| Start managing an existing game | `rivet init --env dev --universe-id UNIVERSE_ID --place-id START_PLACE_ID` | Writes a starter config and versioned editor support locally. Supply the existing universe and start place. |
| Preview a release | `rivet plan --env dev --place main` | Reads live drift and saved state. Place selection limits the build preview. Catalog and settings checks cover the environment. |
| Change listing, media or game settings | `rivet plan --env dev --settings-only`, then `rivet apply --env dev` | Applies these fields without a game build. Catalog changes belong to deploy. |
| Upload a specific existing build | `rivet publish --env dev --place main --file dist/dev/main.rbxl` | Publishes the supplied bytes directly. A fresh invocation can publish identical bytes again. Use deploy for an ordinary repeatable release. |
| Inspect release history | `rivet releases --env dev` | Reads confirmed releases and any active checkpoint. |
| Restore place contents | `rivet rollback RELEASE_ID --env dev` | Republishes versions recorded by that release. Add `--before` to restore the versions it replaced, or `--place main` to restrict the target. Catalog and settings reversions go through config. |

A configured build path resolves from the main config directory. An explicit `--file` resolves from the working directory and requires a single target. Both deploy and publish accept `.rbxl` and `.rbxlx`.

## Handle retries and state

- **Exit 3, `build_required`.** Deploy saved a new binding and regenerated the module before uploading. Rebuild for that environment, then repeat the deploy with the rebuilt artifact.
- **Interrupted deploy or publish.** Rerun the original command with the same state, environment, target selection and build bytes. Rivet can verify an uncertain upload against the live build hash and continue with the remaining places.
- **Exit 4, `recovery_required`.** Run `rivet recover --env dev` to inspect the checkpoint and Roblox history. A recovery action previews its effects. Add `--apply` only to carry out the selected action. A missing operation ID alone does not establish that an upload failed.
- **Credentials and storage.** Supply `RIVET_API_KEY` through the shell or CI secrets. The optional `RIVET_READ_API_KEY` handles universe details, place details and version history. Local state is the default. Gist or S3 can share checkpoints across runners. File backups are opt-in through `backup.beforePublish`. [Roblox API keys and permissions](docs/api-keys.md) · [State setup and migration](docs/state-setup.md)

## Configuration details that affect live resources

- A product key is part of the game’s interface. Use `movedFrom` for a rename that should retain the Roblox ID. Keep the key and remove its effective `price` to take a product off sale while preserving its receipt ID. Add a price later to sell the same item again.
- Omitting an entire item leaves its Roblox sale status and saved binding alone. A declared `socialLinks` map owns the full list, and `socialLinks: {}` clears it.
- Use the [full YAML example](examples/full/rivet.yaml) for field names and the [usage guide](README.md) for editor setup, paid badge budgets, price-change consent, and restart behavior.
