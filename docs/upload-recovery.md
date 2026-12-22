# Recovering interrupted uploads in CI

Tracking is optional. It applies to one place in a versioned `dev` or `staging` deployment. Production, rollbacks and ordinary interactive uploads keep their existing recovery path. Review an unresolved upload with `rivet recover`. Do not treat an empty history or a timeout as proof of rejection.

## Before enabling retries

Upgrade all writers before the first 0.4.0 command that saves state. Schema 8 preserves attempt identities across reruns. Older clients reject the new schema. To disable automation, stop supplying the tracking and retry arguments and keep using the upgraded CLI. Never restore an old state snapshot over later publications.

Retain the exact input file, its SHA-256, the build configuration and generated bindings outside a runner. Only a trusted deployment workflow should provide the source. The example numbers and SHA below are placeholders.

```sh
source_json='{"run_id":123,"run_attempt":1,"sha":"0123456789abcdef0123456789abcdef01234567","release_id":null}'
rivet --env dev deploy --place main --file build.rbxl --version 0.0.0-dev.123+01234567 --upload-source "$source_json"
rivet --env dev upload-status --place main
```

Supply the published numeric release ID for a staging candidate such as `1.2.3-rc.1`. Check the trusted repository, run, branch, release tag, commit, artifact and cancellation state before acting. Rivet enforces the saved target, version and retry limits. The calling workflow enforces GitHub eligibility.

## Handling the result

Inspect the saved upload even on exit 1. Run `upload-status` without a lock while waiting. A read error requires investigation. Only a positive decision below allows another command.

| Action | What the workflow should do |
| --- | --- |
| `idle` | Check the last release before starting a new deployment. A reporting failure can leave a complete release. |
| `observe` | A process died during submission. Run `upload-status --place main --observe` to record the first observed uncertainty under the writer lock. |
| `wait` | Check again later. The earliest retry is `next_at`, in Unix seconds. |
| `pending` | Keep checking the saved Roblox operation. Never replace a known pending operation. |
| `resume` | Use the original version and `deploy --resume-upload RELEASE_ID` to reconcile the saved operation or a matching live file. This cannot start a fresh upload. |
| `retry` | Recheck eligibility, then pass the active release ID in `deploy --retry-upload RELEASE_ID` along with the verified version, place, file and `--upload-source`. |
| `rejected` | Correct the rejection. A higher eligible version can supersede a definitively rejected initial upload. |
| `exhausted` or `review` | Stop automatic submissions. Continue checking for confirmation and alert an operator. |

Wait at least five minutes after each uncertain submission. At most two automatic retries may follow the initial upload. A replacement inherits the remaining time and attempts. Reusing the version requires the same source and bytes. A higher staging candidate must have the same base version. Rivet rechecks both the predecessor and highest published version and saves the submission before sending. A crash immediately after that save consumes the attempt.

An older request can still publish late. Verify the live file with `rivet --env dev verify-live --place main --sha256 DIGEST` before reporting success. Stop on unexpected drift. A pending restart with an unknown outcome requires manual review.

## S3 locking

The bucket must support conditional creation, updates and deletion. New lock objects include a unique token and GitHub job identity when present. The CLI checks ownership and saves state conditionally. If a runner dies, verify that the exact prior writer stopped before conditionally deleting that same lock using its ETag. Never remove a lock based on age. Keep legacy, local or unverifiable owners under manual review.
