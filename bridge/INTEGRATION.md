# Desktop session bridge

Imported from javijec/gentle-session-bridge at 0b3adf17f60e38d40832c4d203ae5d24afedf793, including stage 14. This directory retains its tests, protocol, documentation and optional Rust client. No node_modules or built distribution is checked in. Run Node 24+ npm install, npm run typecheck, npm test, and npm run build from this directory for development. The standalone Rust client is deliberately not part of the Desktop Cargo workspace.

## Install from Desktop

The application embeds package.json and every runtime source module at compile time. No npm or Git network access is required for the default installation. In Settings → Machines, choose a supported local or SSH host, review the bundled revision, then confirm. The installer transmits a bounded UTF-8 payload over stdin, verifies each SHA-256, stages in the original agent directory, refuses symlinks/reparse points and ambiguous layouts, and preserves any replaced managed bundle as a backup. SSH host-key verification and password handling are unchanged. The original agent must be restarted or a new session started to register the extension; the installer does not stop a running agent.

On Unix the target requires Node 24+ on the non-interactive PATH and exactly one recognized Gentle Shell agent directory. Windows uses the supported supervisor or npm installation layout and PowerShell. A clean Windows Desktop-managed Git checkout can migrate; a legacy Unix Git registration, custom path, dirty files or duplicate registration requires manual migration. No automatic removal of an existing unmanaged extension is performed. Optional advanced pinned Git installation remains available. Package inspection verifies the managed marker and hashes, not the authenticity of arbitrary local sources. Update UPSTREAM_REVISION, the embedded revision and DEFAULT_SOURCE together if importing a new revision; the build does not fetch code. The separate stage-11 runtime patch is not automatically applied.

## Validation

Compile and run the Desktop workspace tests, then test fresh installs and managed upgrades against both Windows and Unix targets, including dirty file refusal, registration, multiple layouts and SSH password/key authentication. The bundled code uses the same source-mode CLI as the existing Windows installer. No live host test or current upstream rebase is implied by this integration.

The Unix installer and probe were syntax-checked and tested in four isolated temporary-directory fixtures (fresh install, clean managed update and backup, dirty-file refusal, invalid payload/custom registration/ambiguous layout refusal). The test harness simulates the Node 24 version check; this is not a live Gentle Shell or SSH smoke test. Run `node --test crates/app/src/features/external_discovery/bundled_bridge_install.test.cjs` on Unix.
