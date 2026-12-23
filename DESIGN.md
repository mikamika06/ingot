# Ingot: design

Ingot is a native USB and SD card flasher for macOS and Linux with Rufus's window and options. It writes disk
images byte for byte, turns a Windows 10/11 installer ISO into a FAT32 stick that boots on UEFI and BIOS PCs, adds
a persistent partition to Ubuntu and Debian live ISOs, downloads official images, and formats a stick back to a
plain drive. Everything in this file explains code that carries no comments.

## 1. What people complain about in balenaEtcher

Source: the public issue tracker of balena-io/etcher, read on 22 December 2026 with the GitHub API.
The repository has 34,960 stars, 2,531 issues in total and 665 open. I pulled the top 200 issues by reactions and the
top 200 by comments (329 distinct issues) and searched titles for verification, slow, Electron, telemetry, ads,
password and size. Numbers below are reactions (r) and comments (c) as of that day.

| # | Complaint | Evidence (issue, reactions, comments) | v0.1 |
|---|-----------|----------------------------------------|------|
| 1 | Opening an image fails with `requestMetadata is not a function` | #4150 (91 r, 306 c, open since Dec 2023); still reported in 2025-2026: #4672 macOS ARM (13 r, 19 c), #4678, #4451, #4507, #4480, #4268 | **Removed.** Images are opened natively; every format has byte-exact tests |
| 2 | A fake system password prompt that captures the password | #3321 "Etcher should not fake a system password prompt" (69 r, open); #3309, #2975, #3025, #2644 "Unclear why the password is required" | **Removed.** The real macOS authorization dialog (Security framework + `authopen`); asked only when the drive is not already writable; text names the drive |
| 3 | Telemetry and ads | #2057 "spies on the user without consent" (36 r), #2977 (19 r), #2497 "Ignores Privacy Setting" (18 r, 45 c), #3784 "Telemetry should be opt-in", #2766 (49 c), #2599 "Option to remove Ads" (29 r), #4030 "ads interrupt password prompt" | **Removed.** No telemetry, ads or update checks. The only network code is the image download the user starts (section 6.7) |
| 4 | Size and Electron | #2974 "110MB .exe" (21 r), #3658 "Why is Etcher 139 MB large?" (12 r), #3799 "Please switch from Electron" (21 c), #4532 "macOS 26 and Electron apps have performance issues" (20 r), #3767 Electron EOL, #4702 (Dec 2026) asks for Tauri | **Removed.** One native binary; size measured in the README |
| 5 | Slow start and laggy UI | #1138 "Slow start" (37 c), #2740 "Incredible low performance": "takes almost 5 seconds to display the initial screen" (52 c) | **Removed.** Start time measured in the README |
| 6 | The writer helper fails to start or dies | #4518 "error starting flasher sidecar process" (13 r, 2025), #4274 "Error spawning child process" (12 r, 44 c), #2020 and #3363 "The Writer Process Ended Unexpectedly", #4234 "Unable to proceed past Flash from file" (12 r, 39 c), #4475, #4588 "Etcher does nothing" | **Removed.** Writing happens in-process; the only helper is Apple's `authopen`, which only hands back a file descriptor |
| 7 | Vague verification errors | #4616 "something went wrong after verification completes" (2026, 15 c), #4509, #735 "Improve the validation failed wording" (46 c), #1725 (35 c), #3197 "Lock the drive to prevent failure on verification" (9 r) | **Removed.** A mismatch names the block offset and says what it means; verify reads through the same descriptor before it is closed, so macOS cannot remount the new partitions in between |
| 8 | Compressed image trouble | #2856 "Add zstd support" (22 r, open since 2019), #638 ".gz doesn't return correct file size above 4 GB" (42 c, open), #2859 "check that the archive is not corrupted" for every ISO (37 c), #4498 cannot flash .img.xz, #4022 and #4277 bzip2 "horribly slow" | **Mostly removed.** zstd supported; progress never relies on the gzip 4 GB size field; xz decodes on all cores; bzip2 is still single-threaded (151 MB/s measured) |
| 9 | Fear of wiping the wrong disk | #888 "Make behavior of protected system drives more obvious" (75 c), #3289 "should warn that the disk will be erased", #2102 "Etcher broke my USB" (61 c), #1426 (79 c) | **Removed** as far as code can: the system disk is never listed; a central guard refuses it at write time too; large drives need a second confirmation |
| 10 | Linux packages broken (402 Payment Required, unmet deps) | #4034 (68 c), #3511, #3244, #3078, #4543, #4536, #4602, #4447 missing AppImage | **Removed.** One AppImage and a tar.gz; the binaries link only libc, libm and libgcc_s (section 7) |
| 11 | macOS breakage per release | #2833 Catalina (38 r, 135 c), #2933, #3593 Apple Silicon (18 r, 72 c), #4457 M4 | Partly: native arm64 build; universal binary is a `lipo` step away |
| 12 | Feature requests | #210 Windows images (188 r), #266 backup a drive (170 r), #414 multi-boot (45 r), #413 persistence (24 r) | Windows images and persistence are done (sections 6 and 9); backup and multi-boot are not |

The v0.1 catches: 1 to 9. The claim line combines 4, 5 and 7:
"Flash OS images to USB and SD cards. N MB instead of 546 MB, opens in N ms, verifies every byte."

## 2. Safety model

A bug here can erase the wrong disk, so safety is in the library, not in the UI.

### 2.1 One guard, two entry points

`guard::check(device, policy) -> Verdict` is the only way to reach a device. `guard::approve` wraps it and returns an
`Approved` token. `Destination::Device` only takes an `Approved`. `Drive` has a private field, so no code outside the
crate can build one, and the function that opens a raw device (`macos::open_raw`) is crate-private and takes a `Drive`.

`flash()` calls `Approved::recheck()` right before opening the device, again right after the descriptor is open (the
password dialog can stay open for minutes, and the device node could meanwhile belong to another disk), and once more
before ejecting. Recheck runs the whole guard again and compares a fingerprint (size, block size, media name, bus,
device tree path, IOKit entry name, kind). If the drive changed or was unplugged, nothing is written; if it changed
after writing, it is not ejected. A test detaches an approved RAM disk, attaches another one (which usually gets the
same `diskN`) and checks that the flash is refused and the new disk stays untouched.

After the descriptor is open, `check_opened` confirms with `fstat` and `ioctl` that it is a character device with the
expected device number, block size and block count.

### 2.2 What the guard reads

1. The name must be a whole disk: `diskN`, `/dev/diskN` or `/dev/rdiskN`. Partitions, leading zeros, `..` and anything
   else are refused before any tool runs.
2. A system snapshot, built from three independent sources. If any source fails, every disk is refused:
   - `diskutil list -plist`: every whole disk, its partitions and APFS volumes, their mount points, `OSInternal` flags
     and APFS physical stores.
   - The kernel mount table (`getfsstat`) and `statfs` on `/`, `/System/Volumes/Data`, the home folder (from
     `getpwuid`, plus `$HOME` if it differs) and the running executable. Snapshot mounts such as
     `com.apple.os.update-...@/dev/disk3s1s1` are parsed after the `@`; a `/dev` mount source that cannot be tied to
     a whole disk refuses everything.
   - `diskutil info -plist /`: the parent whole disk of `/` and its APFS physical stores.

   A disk is **protected** if it holds `/`, any `/System/...`, `/private/...`, `/usr/...` or `/Library/...` mount,
   any OS-internal volume, the home folder or this program, or is the physical store under a protected APFS
   container (followed transitively, so booting from an external SSD protects that SSD). If `/` sits in an APFS
   container but no physical store can be found, or `/` is on a disk image, every disk is refused.

   The snapshot is built by a pure function (`macos::build_snapshot`) over the captured tool output, so the
   external-boot case is unit-tested with fixtures: a Mac booted from a USB SSD (`disk4`/`disk5`) with an internal
   disk, a FAT stick and an APFS-formatted stick. On a normal Mac every system disk is also refused for being
   internal, so live tests alone would not show that the protected list works; the fixture test does. APFS volumes
   are also counted against the physical disk under their container, so an APFS-formatted stick is unmounted
   before writing.
3. `diskutil info -plist /dev/diskN` for the disk itself.

### 2.3 Rules (all must pass; unknown means refuse)

- identifier, device node and parent whole disk equal the requested disk, and it is a whole disk;
- not protected;
- `OSInternalMedia` is present and false; `SystemImage` is not true;
- not an APFS container (no container reference, no physical stores, content not `Apple_APFS_Container`);
- `Internal` is present and false; `BusProtocol` is present and not empty;
- `WritableMedia` is present and true (a locked SD card is refused with a hint);
- size is known and non-zero, block size is 512, 1024, 2048 or 4096, size is a whole number of blocks;
- physical disks: `RemovableMediaOrExternalDevice` is true;
- virtual disks and disk images are refused, except test disks in debug mode only: a **RAM disk** that
  `hdiutil info` lists with `ram://` and the current user's uid, or a **disk image** that `hdiutil info` lists as a
  writable, unencrypted read/write image whose backing file is a regular file owned by the current user and that has
  no mounted volumes (attached with `hdiutil attach -nomount`). The boot tests write to such images and then boot
  them in QEMU.

Drives above 140 GB are allowed but flagged `large`: the GUI asks a second time, the CLI needs `--allow-large`.

Known gap kept on purpose: an SD card in a Mac's **built-in** card slot reports `Internal = true`, so v0.1 refuses it.
The rule is "refuse any internal disk". A narrow exception (`Internal` true, removable media, protocol
"Secure Digital") should only be added after testing on real hardware.

### 2.4 Other checks during a flash

- The image file must not live on the target drive (`statfs` of the image path, matched by device and by mount
  point). For Windows installers the temporary folder must not be on it either.
- A file destination may not be the image itself (same device and inode), so `--to-file` cannot truncate the source.
- If the image size is known (raw, xz index, zip directory), it must fit before anything is written. If not known
  (gzip, zstd, bzip2), every write is checked against the drive size.
- File destinations (used by tests and `--to-file`) refuse `/dev/...`, parents that resolve into `/dev`, existing
  non-regular files, and are opened with `O_NOFOLLOW` and checked with `fstat` again, so a symlink swapped in after
  the check is not followed.
- The drive list in the UI comes from `guard::list`, which only returns allowed drives. RAM disks appear only in
  debug mode (`--debug` or `INGOT_DEBUG=1`).

## 3. Writing

- `image::inspect` detects the format from magic bytes, not the extension: gzip, xz, zstd, bzip2, zip, else raw.
  A UDIF `.dmg` (the `koly` trailer) is refused with a conversion hint.
- `image::open` returns a streaming reader. Nothing is unpacked to disk.
  - xz: the stream index is parsed (`xzindex.rs`) to get the exact size and stream count. Single-stream files use
    liblzma's multithreaded decoder; concatenated streams use the single-threaded multi-stream decoder.
  - zip: the zip crate only reads the central directory. Ingot picks the largest `.img/.iso/.raw/.bin/.dd` entry
    (or the only file), seeks to its data and decodes stored, deflate, bzip2, zstd or xz itself, then checks CRC-32
    and length at the end.
  - gzip uses multi-member decoding (pigz output); zstd allows windows up to 2 GiB (`--long=31`).
- Two threads, a pool of 4 page-aligned 4 MiB buffers: the reader thread decompresses into a buffer and hashes it
  (xxh3-128 per 4 MiB chunk); the writer thread does `pwrite` at the offset. The final partial chunk is zero-padded to
  the device block size. Then `DKIOCSYNCHRONIZECACHE` (the legacy request number `0x20006416`); a failure other than
  "not supported" fails the flash, because `fsync` does nothing for a raw device and a silently failed cache flush
  would make "verified" untrue.
- Verify reads the device back through the same descriptor with the same pipeline and compares every chunk hash.
  The first mismatching chunk is reported with its offset. xxh3-128 is not a cryptographic hash; it is used to detect
  bad media, not an attacker.
- The descriptor is closed only after verification, then the disk is ejected (`diskutil eject`), so the UI can say
  "safe to remove". RAM disks are not ejected.
- `diskutil unmountDisk` runs first on every physical target (it also handles APFS, AppleRAID and CoreStorage
  volumes that are not listed under the stick itself), only on the approved and rechecked drive. If macOS mounts
  something again before writing starts, the flash stops with nothing written.
- `flash()` is three steps shared by both write modes: `open_target` (recheck, source-on-target, unmount, open,
  recheck), the payload stream, and `write_and_finish` (write, optional tail wipe, flush, verify, eject).

## 4. macOS authorization

Raw devices are `root:operator 0640`, so a normal user cannot open `/dev/rdiskN` for writing. Ingot never runs as
root and never asks for the password itself.

1. Open `/dev/rdiskN` read-write directly. If that works (RAM disks you created are yours: `you:staff
   brw-r-----`), no privilege is needed. **Writing to a RAM disk you attached needs no privilege; this was tested.**
2. On `EACCES`, call `AuthorizationCreate` for the right `sys.openfile.readwrite./dev/rdiskN` with interaction
   allowed and a prompt text that names the drive. macOS shows its own dialog (SecurityAgent); the rule for
   `sys.openfile.*` is `authenticate-admin` with a 300 s timeout (read with `security authorizationdb read`).
3. Make an external form of the authorization and start `/usr/libexec/authopen -stdoutpipe -extauth -o 2
   /dev/rdiskN` with stdout on one end of a Unix socket pair. authopen checks the right and sends the open
   descriptor back with `SCM_RIGHTS`; Ingot receives it with `recvmsg`, sets close-on-exec and continues.
4. Cancel returns `errAuthorizationCanceled` and Ingot reports "Authorization was cancelled. Nothing was written."

Why `authopen` and not a privileged helper: no installer, no launchd job, nothing left on the system, no code of ours
running as root. The cost is a password prompt on every flash. A `SMAppService` helper would remove the repeated
prompt but needs signing and notarization; that is a v0.2 question.

Tests: the descriptor-passing protocol is tested with a fake `authopen` (a Python script that opens a file in the
project folder and sends the descriptor). The real `authopen` can only be completed with an administrator password,
so it was exercised against a RAM disk (`--auth always`) up to the system dialog, which showed Ingot's prompt text,
and then cancelled by ending the process; the dialog closed with it. `recv_fd` checks the control message length
with a checked subtraction and refuses truncated control messages (`MSG_CTRUNC`).

## 5. GUI

The window copies Rufus's layout, because the people Ingot is for already know it: **Drive properties** (Device,
Boot selection with a SELECT split button whose arrow offers Download, Image option or the persistence slider,
Partition scheme, Target system), **Format options** (Volume label, File system, Cluster size, Check device for bad
blocks with 1 to 4 passes), and **Status** (one bar that is the progress bar and the state text, the About, Download
and Log buttons, START and CLOSE/CANCEL, and a footer with the device count or the current file and an elapsed
timer). The Windows options dialog keeps Rufus's wording. Field names, defaults and the order of choices follow
Rufus, so a Rufus user does not have to read anything new.

- `crates/ingot-app/src/lib.rs` holds the app; `main.rs` only parses arguments. eframe 0.38 with the glow renderer
  and AccessKit; every combo box, the slider and the text field are labelled for screen readers (a test checks it).
- The choices come from the engine, not the UI: `job::choices(boot, drive_size)` lists the schemes, targets, file
  systems and cluster sizes that the selected image allows, and `job::default_layout` picks Rufus's defaults
  (GPT and UEFI for a Windows ISO, the image's own table for a disk image, FAT32 below 32 GB and exFAT above for
  Non bootable). A combo the user changed keeps its value when the image or drive changes; the others follow the
  defaults.
- The window is 560 points wide, not resizable, and its height follows its content, like Rufus.
- Drag and drop anywhere in the window or SELECT (native `NSOpenPanel` or the XDG portal through `rfd`). Without a
  file chooser the footer says so instead of doing nothing.
- The drive list polls `guard::list` on a background thread every 2 s while no flash runs, and logs a refusal only
  when it changes.
- Flash runs on a worker thread; progress goes through a mutex and `request_repaint`. Cancel sets an `AtomicBool`.
  The bar text is drawn twice, clipped by the filled part, so it stays readable on both colours.
- START opens a confirmation that names the drive, the layout ("GPT, UEFI, FAT32, 16 KB clusters"), where it will
  boot, and the bad block passes if any; very large drives need an extra tick.
- On Linux without a way to write (no udisks2 and not root), a banner with the exact command and a Copy button
  shows before anything else.
- No settings file and no analytics.

### 5.1 One binary for the app and the command line

The `ingot` CLI is a library (`crates/ingot-cli/src/lib.rs`, `run_code(argv)`) linked into the app. The app binary
runs the CLI when it is started as `ingot` or with `cli` as its first argument. The Mac bundle's
`Contents/Helpers/ingot` and the Linux tar.gz's `ingot` are symlinks to the app binary, and the AppImage's
`AppRun cli` calls `ingot-app cli`. The TLS stack (rustls with the ring provider) and the engine are therefore in the
download once. A separate `ingot` binary still builds from `crates/ingot-cli` for `cargo install`.

### 5.2 Screenshots

`crates/ingot-app/tests/shots.rs` renders the real app offscreen with egui_kittest and wgpu, so no window opens
and no screen recording is needed. It is skipped unless `INGOT_SHOTS_DIR` is set. `INGOT_SHOTS` picks the scenes
(empty, main, persistence, nonbootable, options, confirm, download, log, flash), `INGOT_SHOT_IMAGE` the image,
`INGOT_SHOT_THEME` light or dark, `INGOT_SHOT_FONT` a font file, and `INGOT_SHOT_DRIVE_BYTES` and
`INGOT_SHOT_DRIVE_ID` the stand-in drive. The `flash` scene runs a real job against an image file
(`INGOT_SHOT_TARGET`) and saves a frame every `INGOT_SHOT_EVERY_MS`. The README pictures come from it, with a real
Windows 11 26H2 ISO, rendered with the macOS system font.

## 6. Windows installer mode

A Windows ISO written byte for byte does not boot from USB on UEFI machines: it is a UDF/ISO 9660 image with no
partition table. Ingot instead builds a FAT32 drive that holds the ISO's files, which UEFI firmware boots directly
through `efi/boot/bootx64.efi` (or `bootaa64.efi`). FAT32 cannot hold a file of 4 GiB or more, and `install.wim`
on current Windows 11 ISOs is larger, so it is split into `install.swm`, `install2.swm`, ... which Windows Setup
reads natively.

### 6.1 Detection

`iso::detect_mode` reads the ISO's directory tree (no mounting) and returns:

- `Windows { arch, install_image, install_size, ui_language }` when `sources/install.wim` or `install.esd` is present
  together with an EFI loader or the `bootmgr` pair. This wins over everything else.
- `Hybrid` when the image starts with an MBR partition or a GPT header (Linux ISOs). Written byte for byte.
- `DataOnly` for other ISOs. Written byte for byte, and `ingot info` warns that it may not boot from USB.

`--raw` in the CLI forces byte-for-byte writing of a Windows ISO.

ISO reading (`crates/ingot-core/src/iso`) is pure Rust with no dependencies. `read_tree` tries UDF first (anchor at
256, N-1 or N-257; block sizes 2048/512/4096/1024), then Joliet, then ISO 9660 with Rock Ridge names. UDF covers
revisions 1.02-2.60: physical, sparable and metadata partitions (mirror fallback), FE and EFE, short/long/extended
descriptors, embedded data, continuation chains, unrecorded extents and CS0 8/16-bit names. VAT (write-once) is
refused. Every file is a list of absolute byte extents in the image; contiguous extents are merged, so install.wim
on a real Windows ISO is one 4.3 GB extent. Every descriptor tag checksum and CRC, partition bound, image bound,
directory cycle, depth, entry count and total size is checked; anything else is `Error::Image`, and a fuzz test shows
it never panics. The architecture comes from the loader name or from `bootmgr.efi`'s PE machine field; the UI
language from `sources/lang.ini` (UTF-8, ANSI or UTF-16) or a `sources/<ll-cc>` folder.

### 6.2 Preparing files

`windows::prepare` runs before anything is written to the drive (phase "Preparing Windows files"):

1. If install.wim is 4 GiB or larger, it is copied out of the ISO into a private temporary folder (`0700`, under
   `$TMPDIR`, removed on drop, also after errors and cancel). Free space is checked first: twice the WIM plus
   256 MiB.
2. wimlib splits it into parts of at most 3800 MiB (`wimlib_split`), then the copy is deleted.
3. The split set is verified with wimlib (`wimlib_verify_wim` with all parts referenced): every blob's SHA-1 is
   checked. Every part must be smaller than 4 GiB.
4. The file list for the FAT32 drive is the ISO's files minus install.wim, plus the parts in `sources/`, plus
   `autounattend.xml` at the root when a setup option is ticked. Files are read straight from the ISO's extents;
   nothing else is copied.

The temporary folder must not be on the target drive (the same `statfs` check as for the image).

### 6.3 FAT32 composer

`fat32::plan` lays out the whole drive and `fat32::stream` produces it as one `Read` from byte 0, so the normal
writer, flush and verify path is reused unchanged (verify reads the drive back and compares hashes with what was
streamed).

- One FAT32 partition at 1 MiB covering the drive, in a GPT (Basic data, the default, "UEFI (non CSM)") or an MBR
  (one active type `0x0C` partition, capped at 2 TiB, "BIOS or UEFI").
- With MBR, Ingot writes its own BIOS boot code: `boot/mbr.asm` (440 bytes: relocate, find the active partition,
  load its boot sector with INT 13h extensions) and `boot/fat32.asm` (a FAT32 boot sector that follows the root
  directory and cluster chain to `bootmgr` and jumps to it). Both are assembled with nasm into the checked-in
  `.bin` files; the Rust side only copies them in and patches the geometry fields.
- Microsoft's default cluster sizes for the partition size (4 KiB up to 8 GiB, 8 KiB up to 16 GiB, 16 KiB up to
  32 GiB, 32 KiB above), at least 65,525 clusters, 32+ reserved sectors aligned so data clusters start on a 1 MiB
  boundary, FSInfo in sector 1 and a backup boot sector in sector 6.
- Directories are laid out breadth first, then each file in one contiguous cluster chain. The two FATs are
  generated on the fly from that plan; nothing is held in memory per cluster.
- Long names (VFAT) with Windows-style short aliases (`AUTOUN~1.XML`) and the NT lower-case bits; labels are
  sanitized to 11 upper-case characters.
- Drives with 4096-byte logical sectors get a FAT32 with 4096-byte sectors.
- The last MiB of the drive is zeroed (`tail_wipe`), so an old backup GPT header from a previous image cannot make
  firmware or an OS see a stale partition table. Verify checks those zeros too.
- Each source must deliver exactly the size it declared; a short or long read fails the flash.

Tests build drives from generated trees and check them with the `fatfs` crate, `fsck.fat` and `mtools` on Linux,
and `fsck_msdos` on macOS. One end-to-end test builds a small Windows-like UDF ISO, forces a split into 1 MiB parts,
flashes it to a file, reads every file back through `fatfs`, verifies and applies the split WIM with wimlib, and
compares the answer file.

### 6.4 Windows setup options

Six checkboxes (CLI flags `--win-*`) are turned into an `autounattend.xml` at the stick's root
(`crates/ingot-core/src/unattend.rs`, `regional.rs`). With no box ticked, no file is written and Setup runs as
Microsoft ships it.

| Option | What is written |
|---|---|
| Remove the TPM 2.0, Secure Boot and 4 GB RAM checks | windowsPE pass: `reg add HKLM\SYSTEM\Setup\LabConfig` `BypassTPMCheck`, `BypassSecureBootCheck`, `BypassRAMCheck` = 1 |
| Remove the online Microsoft account requirement | oobeSystem `HideOnlineAccountScreens`, plus `BypassNRO` = 1 in the specialize pass |
| Create a local account NAME | `UserAccounts/LocalAccounts` in Administrators with an empty password; first-logon commands set "change password at next sign-in" and turn off password expiry so that request sticks |
| Same regional options as this computer | `International-Core-WinPE` (keyboards and locales during Setup; the UI language stays the image's) and `International-Core` plus `TimeZone` for the installed system |
| Turn off data collection, skip privacy questions | `ProtectYourPC` = 3 |
| Turn off BitLocker device encryption | `PreventDeviceEncryption` in SecureStartup-FilterDriver, plus the same registry value |

The local account gets an empty password so that no secret is stored on the stick. Every interpolated value is
validated (account names: 1-20 characters, none of `/ \ [ ] : | < > + = ; , ? * % @ " & ^`, no control characters,
no reserved or device names) and XML-escaped. Regional settings are read from macOS defaults and
`/etc/localtime`, or from Linux locale variables, `localectl` and `/etc/default/keyboard`, and mapped through tables
generated from CLDR `windowsZones.xml`, MS-LCID and Microsoft's default input profile list (`crates/ingot-core/data`,
with the generator scripts and `NOTICE.txt`).

Every setting, pass and value rule follows the Microsoft Learn unattend reference. The LabConfig and BypassNRO
registry values are the only undocumented pieces. Tests check all 63 option combinations on amd64, arm64 and x86
against the documented rules, with `xmllint`, and against Microsoft's unattend schema, which
`data/fetch_unattend_xsd.py` extracts from the Windows ADK installer (kept out of the repository).

### 6.5 wimlib

Splitting and verifying WIM files uses wimlib, loaded at run time with `dlopen` (`crates/ingot-core/src/wim.rs`);
Ingot does not link against it at build time and does not contain wimlib code. Version 1.10 or newer is required.
The loader looks for `INGOT_LIBWIM`, then next to the executable (`../Frameworks` in the macOS app, `../lib`,
`lib`), then the Homebrew paths on macOS or `libwim.so.15` on Linux. Without it, byte-for-byte writing works and
Windows mode reports that wimlib is missing.

The bundled libwim is built `--without-ntfs-3g --without-fuse`, so it depends on nothing but the C library
(`scripts/bundle-macos.sh` and `scripts/package-linux.sh` refuse any other dependency).

### 6.6 Boot tests

A written drive is booted in QEMU, without a real stick:

- Linux (arm64, on macOS with HVF): `scripts/boot-test-linux-arm64.sh` creates a sparse raw image, attaches it with
  `hdiutil attach -nomount`, flashes it with `ingot flash --debug`, detaches it, compares the written prefix with
  the ISO, and boots it with edk2 UEFI as a USB mass-storage device (2 vCPUs, 2 GB). Screenshots come from QMP.
- Windows (x64, on Linux with TCG): `ingot flash <iso> --to-file stick.img --size 16G` with setup options, then
  `CPU=Nehalem scripts/boot-test-windows-x64.sh stick.img out` boots it with OVMF (no Secure Boot, no TPM, 2 GB RAM,
  so all three Windows 11 checks fail) as a removable USB stick next to an empty NVMe disk, takes a screenshot every
  30 s, and leaves QEMU running for `scripts/qmp.py ... keys` to step through Setup. Under TCG, `-cpu max` left
  Windows PE spinning at the boot logo for 40 minutes (no new code translated); `-cpu Nehalem` (an x86-64-v2 model,
  which Windows 11 24H2 needs for POPCNT and SSE4.2) reached Setup in 3 minutes.
- Result with the Windows 11 Enterprise LTSC evaluation ISO: with the options, Setup skipped the language, keyboard
  and setup-option pages (the answer file was read from the stick) and went from "Select Image" (the editions are
  read from the split `install.swm` set) to the licence terms. Without options, the same stick stopped at "This PC
  doesn't currently meet Windows 11 system requirements".
- Result with Windows 11 26H2 English x64 (9.0 GB, `install.wim` 8.2 GB, split into parts under 4 GiB), written with the
  TPM/Secure Boot/RAM bypass, no online account, a local account, no privacy questions and no BitLocker:
  - GPT, UEFI: 124 s to write and verify a 16 GB image, 170 MB peak memory; booted under OVMF (`scripts/boot-usb.sh
    img out ovmf`, `CPU=Nehalem`) to Windows Setup in about 6 minutes, listed the editions, and went past the
    requirements check to the licence terms.
  - MBR, BIOS or UEFI: 126 s; booted under SeaBIOS through Ingot's MBR and FAT32 boot code to the same Setup pages.

### 6.7 Download

The Download button (and `ingot download`) fetches an ISO from the publisher's own server: Windows 11 and 10
through the same requests Microsoft's download page makes (product, release, edition, language, architecture), and
Ubuntu, Kubuntu, Xubuntu, Linux Mint, Debian and Fedora from their release listings. Where the publisher lists a
SHA-256 (`SHA256SUMS`, `sha256sum.txt`, Fedora's `releases.json`), it is checked after the download. HTTPS is ureq with rustls and the ring provider and the Mozilla root set compiled in. When Microsoft
refuses a request (it does for some networks), the dialog offers "Open the download page" instead.


## 7. Linux

The guard has the same shape on Linux (`crates/ingot-core/src/linux.rs`): capture facts, then a pure function judges
them, so every rule is tested from fixtures, including real captures from a container and an Ubuntu VM.

- Sources: `lsblk -J -b` with fixed columns, `/sys/class/block`, `/proc/self/mountinfo` and `/proc/swaps`, plus a
  `stat` of every path that matters.
- Only whole disks that are removable, hot-plug, USB or SD are allowed. eMMC, virtual, optical, floppy, RAM, network,
  device-mapper and RAID devices are refused by name class.
- The system is located by tracing `/`, `/boot`, `/boot/efi`, `/usr`, `/var`, `/home`, the user's home, the running
  program and swap, through overlay layers, loop backing files, ZFS pools, btrfs members, and holder and slave links.
  A disk reached through a shared stack is protected as a whole. Every unknown fact fails closed: an untraceable
  mount, a missing sysfs value, or lsblk and sysfs disagreeing. In a container whose overlay layers are not visible,
  no drive is offered.
- A snapshot is valid only if the set of block devices did not change while it was read; otherwise udev settles and
  the capture is retried (up to 4 times), then it fails closed. macOS does the same with the `diskutil list` disk
  set, because a disk attached or detached during the reads made the checks refuse at random.
- Loop devices are test disks in debug mode only, and only when their backing file is a regular, undeleted file
  owned by the user, with nothing mounted.
- Writing opens the disk with `O_EXCL` (and `O_DIRECT` when possible), which fails if anything is mounted or claimed
  and blocks remounts while the disk is open. The opened device number and size are compared with the approved
  drive. Flushing is `fsync` plus `BLKFLSBUF`. Eject is `udisksctl power-off`, then `eject`; SD cards are only
  unmounted.
- A normal user can write. The drive is first opened directly; if that is refused with `EACCES` or `EPERM` and the
  process is not root, udisks2 is asked to open it (`org.freedesktop.UDisks2.Block.OpenDevice`, mode `rw`, flags
  `O_EXCL | O_DIRECT`, on `/org/freedesktop/UDisks2/block_devices/<kernel name>`). udisks2 asks polkit (action
  `org.freedesktop.udisks2.open-device`), polkit asks for a password, and the open descriptor comes back over D-Bus.
  It goes through the same device number, sector size and size checks as a descriptor opened directly.
  `--auth never` skips this.
- The D-Bus client (`crates/ingot-core/src/dbus.rs`) is written by hand: a Unix socket to the system bus, SASL
  `EXTERNAL`, `NEGOTIATE_UNIX_FD`, `Hello`, one method call with the `ALLOW_INTERACTIVE_AUTHORIZATION` header
  flag, and the reply with its descriptor in `SCM_RIGHTS`. It adds about 37 KB to the stripped CLI and no
  dependency. The wait for `OpenDevice` has no time limit, because a person is typing.
- The password dialog belongs to the desktop's polkit agent. When stdin is a terminal and `pkttyagent` is
  installed, it is started for this process with `--fallback` for the length of the call, so the password is asked
  in the terminal if the session has no agent, and it is then stopped by its PID.
- A dismissed dialog reads as a cancelled authorization when the agent reports it as dismissed (`lxpolkit` does
  not: closing its window looks like a refusal, and the message covers both). Ctrl+C at the terminal prompt is also
  a cancellation. A wrong password, or no way to ask for one, is an error that says so. If the system bus or udisks2 is not there, the message says to run with `sudo`.
- `access::write_access()` reports a system password prompt when the bus has or can start
  `org.freedesktop.UDisks2`, and otherwise that writing is unavailable, with the `sudo` command.
- The binaries link only libc, libm and libgcc_s; X11, Wayland, EGL/GL and xkbcommon are loaded at run time. The
  AppImage carries `libxkbcommon.so.0`, `libxkbcommon-x11.so.0` and `libxcb-xkb.so.1` (about 190 KB), which a
  minimal desktop install may lack. `AppRun` puts each on the library path only when the system has no copy of its
  own. Release builds run on Ubuntu 22.04 (glibc 2.35).

Tests: 24 Linux guard tests from fixtures, including mutation checks (each rule broken on purpose makes a test
fail). In an Ubuntu 24.04 VM with emulated USB, SD, SATA, NVMe, virtio, optical, floppy and loop devices, every
internal, system and special device was refused, and flashes to a USB stick, an SD card and a loop device verified
byte for byte and ejected.

## 8. Format, Non bootable and bad blocks

- Non bootable writes an empty FAT32 or exFAT volume (`format.rs`, with `fat32` and `exfat` composers) in a GPT or
  MBR, with Microsoft's default cluster size for the size or the one chosen, so a flashed stick can be turned back
  into a normal drive.
- Check device for bad blocks writes a pattern (0x55, 0xAA, 0xFF, 0x00 for passes 1 to 4) over the whole drive and
  reads it back before the real write. A mismatch stops the job with the offset and says the drive is faulty or
  smaller than it claims (fake capacity sticks fail this way). It goes through the normal writer, so the same guard,
  authorization and verify code is used.

## 9. Persistence for live ISOs

`live::inspect` recognises casper (Ubuntu and its flavours, Mint) and Debian live ISOs from their GRUB and
isolinux configs. With a persistent size chosen, the ISO is written byte for byte through a `PatchReader` that:

- adds `persistent` (casper) or `persistence` (Debian) to every kernel line in the boot configs inside the image,
  keeping each file's length, so the ISO 9660 and El Torito structures stay valid;
- adds a partition after the image in its MBR, or in its GPT (and the backup GPT at the end of the drive), with CRCs
  recomputed.

The partition is an ext4 file system built by `ext4.rs` (labelled `writable` for casper, `persistence` with a
`persistence.conf` of `/ union` for Debian): superblock, group descriptors, bitmaps, inode tables, an empty
journal, root and lost+found. It is streamed as regions, mostly zero ranges, so a 4 GB partition costs a
few MB of writing; verify reads the regions back.

xorriso-made GPTs (Ubuntu 26.10) declare 248 partition entries. Ingot accepts any entry count whose array fits
before the first usable LBA, refuses the image if any entry past the 128th is in use, and rewrites the table with
128 entries. A test builds such an image and checks the result.

Proof: Ubuntu 26.10 desktop (6.6 GB) with 4 GB of persistence written to a 16 GB image in 6.0 s with 23 MB peak
memory; `e2fsck -fn` found the new file system clean; it booted under OVMF with `persistent` on the kernel line and
the overlay's upper directory on the `writable` partition; a file written in the live session was read back from
the partition with `debugfs` after power-off; the same stick then booted under SeaBIOS, and the file was still in
the user's home folder.

## 10. Measurements

Every number in the README comes from a script or a command that can be rerun:

- Sizes: `scripts/bundle-macos.sh` prints the bundle size (sum of file sizes) and the zip is `ditto -c -k
  --keepParent`; `scripts/package-linux.sh` prints the AppImage and tar.gz sizes. balenaEtcher's sizes are the
  `size` fields of its v2.1.12 release assets from the GitHub API (`Etcher-2.1.12-arm64.dmg` is 201,357,364 bytes)
  and the installed app's size with `du`.
- Windows and Ubuntu write times: `ingot flash <iso> --to-file stick.img --size 16G ...` on a shared AMD EPYC 7B13
  Linux machine, wall time from the shell and peak memory from `getrusage(RUSAGE_CHILDREN)`.
- Mac start time and memory: `scripts/measure-macos.sh` (first frame through `scripts/startup.py`, idle RSS with
  `ps`, CLI peak with `/usr/bin/time -l`, write and verify of a 1 GiB image to a RAM disk).

## 11. Layout

```
crates/ingot-core   library: image, guard, flash, macos (diskutil, authopen, ioctl), linux, xzindex,
                    iso (UDF/ISO 9660), fat32, wim (wimlib loader), windows, unattend, regional
crates/ingot-core   also: job (choices and defaults), live, ext4, exfat, format, parttable, download, dbus, access
crates/ingot-cli    `ingot` command line, as a library (run_code) and a thin binary
crates/ingot-app    the window (lib.rs, widgets.rs, theme.rs), the multi-call main.rs, tests/shots.rs
scripts/            bundle (macOS), package (Linux tar.gz and AppImage), measure, boot tests, icon, RAM disk cleanup
```
