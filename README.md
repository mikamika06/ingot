# Ingot, Rufus for Mac and Linux

**Rufus for Mac and Linux:** the same window and options, Windows 11 and Linux boot USBs, from a 3.8 MB download (balenaEtcher's is 201 MB). Rufus itself runs only on Windows; Ingot is a separate native app that makes Windows 10 and 11 installer USBs and Linux live USBs on a Mac or a Linux PC.

Website: [mikamika06.github.io/ingot](https://mikamika06.github.io/ingot/), with guides for [Rufus for Mac](https://mikamika06.github.io/ingot/rufus-for-mac/), [Rufus for Linux](https://mikamika06.github.io/ingot/rufus-for-linux/) and [a Windows 11 USB on a Mac](https://mikamika06.github.io/ingot/windows-11-usb-on-mac/).

<p align="center"><img src="docs/ingot-hero.gif" width="560" alt="Ingot with a Windows 11 ISO: the Rufus layout, the Windows options, the erase confirmation, progress, done, and the stick booting to Windows 11 Setup"></p>

## Install

- **macOS, Apple silicon:** [ingot-macos-arm64.zip](https://github.com/mikamika06/ingot/releases/latest/download/ingot-macos-arm64.zip)
- **macOS, Intel:** [ingot-macos-x86_64.zip](https://github.com/mikamika06/ingot/releases/latest/download/ingot-macos-x86_64.zip)
- **Linux x86_64:** [ingot-linux-x86_64.AppImage](https://github.com/mikamika06/ingot/releases/latest/download/ingot-linux-x86_64.AppImage), or the [tar.gz](https://github.com/mikamika06/ingot/releases/latest/download/ingot-linux-x86_64.tar.gz) with the same files
- **From source:** `cargo build --release -p ingot-app` (Rust 1.100; Windows mode also needs wimlib: `brew install wimlib` or your distribution's libwim)

Unzip, open Ingot, pick an ISO with SELECT (or drop it on the window), pick the stick, press START.

The Mac app is signed ad hoc, not notarized. If you downloaded it in a browser, run this once after unzipping:

```sh
xattr -d com.apple.quarantine Ingot.app
```

On Linux, run `chmod +x ingot-linux-x86_64.AppImage && ./ingot-linux-x86_64.AppImage`; Linux asks for your password when Ingot writes (through udisks2 and polkit; without them, use `sudo -E`).

## What it does

The window is Rufus's: Device, Boot selection, Image option, Partition scheme, Target system, Volume label, File system, Cluster size, Check device for bad blocks, Status, START. Ingot writes the image, reads every byte back to check it, and ejects the drive.

- **Linux and other disk images** (`.iso`, `.img`, `.raw`, also compressed as `.gz`, `.xz`, `.zst`, `.bz2` or `.zip`) are written byte for byte, decompressing on the fly.
- **Windows 10 and 11 ISOs** are detected and written as a FAT32 drive: GPT for UEFI PCs, or MBR with Ingot's own boot code for BIOS and UEFI PCs. `install.wim` files over 4 GB (every current Windows 11 ISO) are split into `.swm` parts that Windows Setup reads natively, and the split is verified before anything is written.
- **Windows setup options**, with Rufus's wording and all off by default, go into an `autounattend.xml` on the drive:
  - remove the TPM 2.0, Secure Boot and 4 GB RAM checks;
  - remove the online Microsoft account requirement;
  - create a local account with a name you choose (no password is stored on the drive: the account starts without one and Windows asks you to set it at the next sign-in);
  - use this computer's keyboard, region and time zone;
  - turn off data collection and skip the privacy questions;
  - turn off automatic BitLocker device encryption.
- **Ubuntu, Mint and Debian live ISOs** can get a persistent partition (the slider under Boot selection): files and settings you change in the live system are kept on the stick across reboots.
- **Download** (the arrow next to SELECT) gets Windows 11 and 10 from Microsoft, and Ubuntu, Kubuntu, Xubuntu, Mint, Debian and Fedora from their own servers, checking the published SHA-256 where there is one.
- **Non bootable** formats a stick back to an empty FAT32 or exFAT drive. **Check device for bad blocks** writes and reads back 1 to 4 patterns over the whole drive first, which also catches fake-capacity sticks.
- **Only removable and external drives are listed.** Internal disks, the disk the system runs from, APFS containers and anything Ingot is unsure about are refused, in the app and in the CLI, before anything is opened for writing.

<p align="center"><img src="docs/windows-options.png" width="420" alt="The Customize Windows installation dialog over a Windows 11 ISO: remove the 4 GB RAM, Secure Boot and TPM 2.0 requirement, remove the online Microsoft account requirement, create a local account, regional options, disable data collection and disable BitLocker"> <img src="docs/persistence.png" width="420" alt="Ingot with an Ubuntu 26.10 ISO on a 32 GB stick and the persistent partition slider at 8 GB, GPT for BIOS or UEFI"></p>

The same engine is a command line tool: `ingot list`, `ingot info <image>`, `ingot flash <image> <disk>`, `ingot download windows11`. In the Mac app it is `Ingot.app/Contents/Helpers/ingot` (a link to the app itself); the AppImage runs it with `./ingot-linux-x86_64.AppImage cli list`.

## Is there a Rufus for Mac or Linux?

Not from Rufus: it is a Windows program. Ingot is an independent app with Rufus's window and options for macOS (Apple silicon and Intel) and x86_64 Linux. It makes Windows 10 and 11 installer USBs for PCs, with Rufus's setup options, and Linux live USBs, with persistence for Ubuntu, Mint and Debian. balenaEtcher, the usual answer on a Mac, writes disk images but has no Windows installer mode. Ingot does not make macOS installers, and its Windows sticks are for PCs: an Apple silicon Mac cannot boot them.

## Proof

**Windows 11 26H2.** The English x64 ISO (9.0 GB, `install.wim` 8.2 GB) was written with the TPM, online-account, local-account, privacy and BitLocker options to a 16 GB drive image twice: GPT for UEFI (124 s) and MBR for BIOS or UEFI (126 s), every byte verified. Each image was booted in QEMU as a USB stick on a CPU and VM with no TPM and no Secure Boot, under UEFI and under a legacy BIOS. Both reached Windows 11 Setup, listed the editions from the split `install.swm` set, and went past the requirements check to the licence terms:

![The GPT stick under UEFI firmware and the MBR stick under BIOS firmware, both at Windows Setup's licence page](docs/windows-26h2-boot.png)

**Windows 11 LTSC, with and without the options.** The Windows 11 Enterprise LTSC evaluation ISO (5.1 GB, `install.wim` 4.3 GB) was written to a 16 GB drive image and booted in QEMU with UEFI firmware, no TPM, no Secure Boot and 2 GB of RAM, as a USB stick. Setup read the list of editions from the split `install.swm` and `install2.swm`. Without options it stopped at the requirements check; with the options it skipped the language pages and went past the check:

![Without options Setup stops at "This PC doesn't currently meet Windows 11 system requirements"; with the checks removed it continues to the licence terms](docs/windows-setup-check.png)

**Linux and persistence.** Ubuntu 26.10 desktop with 4 GB of persistence was written in 6.0 s. It booted under UEFI, a file written in the live session was still there after a reboot under BIOS, and `e2fsck` found the new partition clean. The Debian 13.8 arm64 netinst ISO booted to the GRUB menu and the installer in QEMU (edk2 UEFI, as a USB stick).

## Numbers

| | Ingot | balenaEtcher 2.1.12 |
|---|---|---|
| Mac download | **3.8 MB** zip | 201.4 MB DMG |
| Mac app, installed | **7.4 MB** (app, CLI and wimlib) | 545.9 MB |
| Linux download | **6.6 MB** AppImage (app, CLI and wimlib) | 200.1 MB zip |
| Windows 11 USB | yes, with Rufus's options | no Windows installer mode |

Measured on an Apple M4 Max with macOS 27.2.1:

- **First frame on screen:** 161 ms median over 15 launches.
- **Memory:** 121 MiB for the idle app window; 24 MB peak for the CLI writing a 1 GiB image.
- **Write and verify, 1 GiB raw image to a RAM disk:** written in 0.13 to 0.26 s and read back in 0.06 to 0.10 s (3 runs). `cp` of the same image to the same raw device took 0.26 to 0.27 s. A real USB stick is far slower than either; Ingot adds no overhead of its own.

Measured on a shared AMD EPYC 7B13 Linux machine:

- **Windows 11 26H2 ISO (9.0 GB) to a 16 GB FAT32 drive image:** 124 s, most of it splitting and checking the 8.2 GB `install.wim`; 170 MB peak memory.
- **Ubuntu 26.10 (6.6 GB) with 4 GB of persistence:** 6.0 s to write and verify; 23 MB peak memory.

How each number was measured is in [DESIGN.md](DESIGN.md#10-measurements). The Etcher sizes are those of its release downloads.

## Safety

A flasher that writes to the wrong disk destroys someone's data, so the guard is the core of Ingot, not a dialog box:

- One function decides whether a disk may be written. It reads `diskutil` (macOS) or `lsblk` and sysfs (Linux), traces where `/`, the home folder, swap and the running program live, and refuses unless the disk is removable or external and holds none of them. Unknown means no.
- It runs again right before the disk is opened, right after, and before eject, and compares a fingerprint, so a disk swapped in the meantime is refused.
- On macOS, Ingot never runs as root: writing goes through `authopen`, so macOS asks for your password in its own dialog for that one disk.

Details are in [DESIGN.md](DESIGN.md).

## License

MIT or Apache-2.0.

Ingot is an independent project, not affiliated with Rufus or its author.
