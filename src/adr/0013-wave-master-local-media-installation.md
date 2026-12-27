# 0013. Install WaveMaster games from local directories

**Status** — Accepted

## Context

BGI 1.00 build 265.5 uses `80:F2` to install files distributed across
optical volumes. Platinum Wind's `launcher._bp` calls it at `0x64D` and
`0x90A`. The native handler at `41C8C0` passes eleven operands to `416380`
and pushes one success status. It groups a terminated file list using a
per-volume count, marker and prompt. Later BGI installers use a different
layout. [WaveMaster ABI audit](wave-master-265-5-abi-audit.md)

The source may already be extracted into one folder or split into local
directories. A standard installation can omit a voice archive that the
game later locates through `80:3F`. The original installer also records the
installation directory in a Windows folder. The launcher reads that record
through `80:F8` and obtains its containing directory through `80:F9`.
[Windows filesystem emulation](0004-windows-filesystem-emulation.md)

## Decision

- Decode the eleven-operand contract only for the WaveMaster 265.5
  profile. A successful import pushes `1`. Missing source files or an
  installation error push `0` and allow the launcher to continue.
- Select the extracted directory containing the game executable. For each
  volume, look for its marker and complete file group at the root or in an
  immediate child directory. A complete group at the root can omit its
  marker. A sibling directory can supply a group when it contains the
  expected marker. For example, select `release/Disc 1` if it contains the
  executable and keep the second volume in `release/Disc 2`. Directory
  names are immaterial. Resolve payload names case-insensitively and copy
  their relative paths to the selected destination.
- Resolve every requested source before copying. Stage replacements on
  the destination filesystem and restore previous files if publication
  fails. Keep unrelated files in an existing installation. Write the
  uninstall list with relative file names and the original save-entry
  conventions. Publish the path marker after the payload and manifest.
- Store the launcher marker under the source game's
  `.ethornell-install/markers` directory. `80:F8` reads the native
  backslash-terminated path record, and `80:F9` returns the guest-visible
  location of the same marker directory so the existing launcher can
  delete its marker. Installation requires a writable destination and
  writable source metadata directory.
- Store the resolved local volume locations under the installed game's
  `.ethornell-install/media` directory. `80:3F` consults this mapping
  before its existing removable-media search. It indexes the selected
  local directory as a secondary source for script archive reads and
  sound, allowing a standard installation to keep its voice archive in
  the extracted source.

## Consequences

Desktop scripts can install from local copies without mounting disc images.
The resolved source directories must remain available for assets omitted
by a standard installation. A full installation copies the files listed
by the launcher and can use those copies after moving the source.
Devices with the restricted file policy retain their existing filesystem
authorization rules.

The installer uses game-local metadata. It leaves Windows system folders,
registry entries, and the execution of the original uninstaller outside
this workflow. Rollback covers errors reported during publication while
the process is running. It preserves the previous file backups if a
rollback operation itself fails.

The regression test dispatches the original selectors against two extracted
directories, reopens the path marker, and reads an archive entry that
remains in the second source directory. It also checks that a failed retry
preserves the previous installation.
