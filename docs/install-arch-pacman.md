# Install on Arch Linux with pacman

How to install, update and remove the Gentle Shell app with pacman, from a community repository. [Install](install.md) covers the official downloads, the requirements and building from source.

> [!IMPORTANT]
> **This package is not official.** [@Reaan06](https://github.com/Reaan06) maintains it in [gentle-shell-pacman](https://github.com/Reaan06/gentle-shell-pacman); this project neither builds nor reviews it. Adding the repository means trusting its maintainer and signing key. If you'd rather not, use the [official tarball](install.md#easiest-download-a-release).

## What you get

| | |
| --- | --- |
| Package | `gentle-shell-gpui`, for x86_64: the app, `gentle-shell-server`, the launcher entry and the icon. |
| Binaries | The Linux ones from this project's stable releases, checked against each release's `SHA256SUMS` and not recompiled. |
| Signature | The maintainer's own key, `9558AE104BDBC718B747C872B6E67D8D13716F7B`. It shows the package came from that repository unchanged, not that this project reviewed it. |
| New versions | The repository looks for a new stable release every hour. Prereleases are left out. |

## Install

1. Add the key that signs the packages:

   ```bash
   curl -fsSLO https://raw.githubusercontent.com/Reaan06/gentle-shell-pacman/main/gentle-shell.asc
   sudo pacman-key --add gentle-shell.asc
   sudo pacman-key --finger 9558AE104BDBC718B747C872B6E67D8D13716F7B
   sudo pacman-key --lsign-key 9558AE104BDBC718B747C872B6E67D8D13716F7B
   ```

2. Add the repository at the end of `/etc/pacman.conf`:

   ```ini
   [gentle-shell]
   SigLevel = Required DatabaseOptional
   Server = https://github.com/Reaan06/gentle-shell-pacman/releases/download/x86_64
   ```

3. Install the app:

   ```bash
   sudo pacman -Syu gentle-shell-gpui
   ```

If you have `gentle-shell-gpui-bin` or `gentle-shell-gpui-git` from the AUR, pacman asks to remove it, because they install the same files. Your settings and sessions stay.

On first launch the app checks what else it needs: see [First run](install.md#first-run--setup-checks-whats-missing).

## Update

```bash
sudo pacman -Syu
```

Don't use **Download & install** inside the app: it can't write to `/usr/bin`, where pacman puts the app, and says so.

## Uninstall

Stop the server first, since it can keep running after you quit the app:

```bash
gentle-shell-server uninstall
sudo pacman -Rs gentle-shell-gpui
sudo pacman-key --delete 9558AE104BDBC718B747C872B6E67D8D13716F7B
```

Then delete the `[gentle-shell]` section from `/etc/pacman.conf`. The app's data stays until you delete it: the folders are in [Uninstall](install.md#uninstall).

## Report a problem

- With the package, the signature or an update: [gentle-shell-pacman's issues](https://github.com/Reaan06/gentle-shell-pacman/issues).
- With the app itself: [this repository's issues](https://github.com/Gentleman-Programming/gentle-shell-gpui/issues).
