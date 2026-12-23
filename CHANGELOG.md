# Changelog

## v0.1.0

First release.

- Write disk images (raw, `.gz`, `.xz`, `.zst`, `.bz2`, `.zip`) to USB sticks and SD cards on macOS and Linux, and read every byte back to verify.
- Windows 10 and 11 ISOs become UEFI-bootable FAT32 drives; `install.wim` over 4 GB is split into `.swm` parts and checked with wimlib.
- Optional Windows setup answers: no TPM, Secure Boot or RAM check, no online account, a local account, this computer's regional settings, no privacy questions, no automatic BitLocker.
- A drive guard that only allows removable or external drives and refuses the system disk, internal disks and anything it cannot identify.
- Rufus's window: Device, Boot selection, Image option, Partition scheme, Target system, Volume label, File system, Cluster size, bad block check, Status.
- Windows drives as GPT for UEFI or MBR with Ingot's own BIOS boot code for BIOS and UEFI.
- Persistent partition for Ubuntu, Mint and Debian live ISOs.
- Download Windows 11 and 10 from Microsoft, and Ubuntu, Kubuntu, Xubuntu, Mint, Debian and Fedora from their servers, with checksum checks.
- Non bootable: format a stick back to FAT32 or exFAT.
- Linux: writing as a normal user through udisks2 and polkit.
- One binary for the app and the `ingot` command line tool.
