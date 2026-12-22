# Changelog

## v0.1.0

First release.

- Write disk images (raw, `.gz`, `.xz`, `.zst`, `.bz2`, `.zip`) to USB sticks and SD cards on macOS and Linux, and read every byte back to verify.
- Windows 10 and 11 ISOs become UEFI-bootable FAT32 drives; `install.wim` over 4 GB is split into `.swm` parts and checked with wimlib.
- Optional Windows setup answers: no TPM, Secure Boot or RAM check, no online account, a local account, this computer's regional settings, no privacy questions, no automatic BitLocker.
- A drive guard that only allows removable or external drives and refuses the system disk, internal disks and anything it cannot identify.
- Native app (egui) and the `ingot` command line tool.
