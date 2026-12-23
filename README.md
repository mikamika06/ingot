# Ingot

Rufus only runs on Windows. Ingot makes Windows and Linux boot USBs from a Mac or a Linux PC, in one app under 7.5 MB.

<p align="center"><img src="docs/windows-options.png" width="560" alt="Ingot's Windows setup options: remove the TPM, Secure Boot and RAM checks, skip the online account, create a local account, regional settings, privacy, BitLocker"></p>

## Install

- **macOS, Apple silicon:** [ingot-macos-arm64.zip](https://github.com/mikamika06/ingot/releases/latest/download/ingot-macos-arm64.zip)
- **macOS, Intel:** [ingot-macos-x86_64.zip](https://github.com/mikamika06/ingot/releases/latest/download/ingot-macos-x86_64.zip)
- **Linux x86_64, AppImage:** [ingot-linux-x86_64.AppImage](https://github.com/mikamika06/ingot/releases/latest/download/ingot-linux-x86_64.AppImage), or the [tar.gz](https://github.com/mikamika06/ingot/releases/latest/download/ingot-linux-x86_64.tar.gz) with the same files
- **From source:** `cargo build --release -p ingot-app -p ingot` (Rust 1.100; Windows mode also needs wimlib: `brew install wimlib` or your distribution's libwim)

The Mac app is signed ad hoc, not notarized. If you downloaded it in a browser, run this once after unzipping:

```sh
xattr -d com.apple.quarantine Ingot.app
```

On Linux, run `chmod +x ingot-linux-x86_64.AppImage && ./ingot-linux-x86_64.AppImage`; your password is asked for when Ingot writes (needs udisks2 and polkit; without them, use `sudo -E`).

## What it does

Pick an image, pick a drive, press Flash. Ingot writes the image, reads every byte back to check it, and ejects the drive.

- **Linux and other disk images** (`.iso`, `.img`, `.raw`, also compressed as `.gz`, `.xz`, `.zst`, `.bz2` or `.zip`) are written byte for byte, decompressing on the fly.
- **Windows 10 and 11 ISOs** are detected and written as a FAT32 drive that UEFI PCs boot from. `install.wim` files over 4 GB (every current Windows 11 ISO) are split into `.swm` parts that Windows Setup reads natively, and the split is verified before anything is written.
- **Windows setup options**, all off by default, go into an `autounattend.xml` on the drive:
  - remove the TPM 2.0, Secure Boot and 4 GB RAM checks;
  - remove the online Microsoft account requirement;
  - create a local account with a name you choose (no password is stored on the drive: the account starts without one and Windows asks you to set it at the next sign-in);
  - use this computer's keyboard, region and time zone;
  - turn off data collection and skip the privacy questions;
  - turn off automatic BitLocker device encryption.
- **Only removable and external drives are listed.** Internal disks, the disk the system runs from, APFS containers and anything Ingot is unsure about are refused, in the app and in the CLI, before anything is opened for writing.

The same engine is a command line tool: `ingot list`, `ingot info <image>`, `ingot flash <image> <disk>`. In the Mac app it lives at `Ingot.app/Contents/Helpers/ingot`; the AppImage runs it with `./ingot-linux-x86_64.AppImage cli list`.

## Proof

**Windows 11 Setup starts from an Ingot drive.** The Windows 11 Enterprise LTSC evaluation ISO (5.1 GB, `install.wim` 4.3 GB) was written to a 16 GB drive image and booted in QEMU with UEFI firmware, no TPM, no Secure Boot and 2 GB of RAM, as a USB stick. Setup read the list of editions from the split `install.swm` and `install2.swm`. Without options it stopped at the requirements check; with the options it skipped the language pages and went past the check:

![Without options Setup stops at "This PC doesn't currently meet Windows 11 system requirements"; with the checks removed it continues to the licence terms](docs/windows-setup-check.png)

**Linux.** The Debian 13.8 arm64 netinst ISO written by Ingot booted to the GRUB menu and the installer in QEMU (edk2 UEFI, as a USB stick).

## Numbers

| | Ingot | balenaEtcher 2.1.12 | macUSB |
|---|---|---|---|
| Mac app, installed | **7.4 MB** (app, CLI and wimlib) | 545.9 MB | |
| Mac download | **3.7 MB** zip | 201.4 MB DMG | 33.1 MB DMG |
| Linux | **6.5 MB** AppImage (app, CLI and wimlib) | | |

Measured on an Apple M4 Max with macOS 27.2.1:

- **First frame on screen:** 161 ms median over 15 launches.
- **Memory:** 121 MiB for the idle app window; 24 MB peak for the CLI writing a 1 GiB image.
- **Write and verify, 1 GiB raw image to a RAM disk:** written in 0.13 to 0.26 s and read back in 0.06 to 0.10 s (3 runs). `cp` of the same image to the same raw device took 0.26 to 0.27 s. A real USB stick is far slower than either; Ingot adds no overhead of its own.

Measured on a shared AMD EPYC 7B13 Linux machine:

- **Windows 11 ISO (5.1 GB) to a FAT32 drive image:** 61 to 69 s, most of it splitting and checking the 4.3 GB `install.wim`; 106 MiB peak memory.

Ingot's numbers come from `scripts/measure-macos.sh`, `scripts/package-linux.sh` and the boot test scripts in `scripts/`. The Etcher and macUSB sizes were measured from their release downloads.

## Safety

A flasher that writes to the wrong disk destroys someone's data, so the guard is the core of Ingot, not a dialog box:

- One function decides whether a disk may be written. It reads `diskutil` (macOS) or `lsblk` and sysfs (Linux), traces where `/`, the home folder, swap and the running program live, and refuses unless the disk is removable or external and holds none of them. Unknown means no.
- It runs again right before the disk is opened, right after, and before eject, and compares a fingerprint, so a disk swapped in the meantime is refused.
- On macOS, Ingot never runs as root: writing goes through `authopen`, so macOS asks for your password in its own dialog for that one disk.

Details are in [DESIGN.md](DESIGN.md).

## License

Ingot is MIT or Apache-2.0, at your option. Windows mode loads wimlib (LGPL 2.1 or later, built without NTFS-3G) at run time; its licence and source link ship with the app.
