# ADR-0019: Rename the project from Armarium to Tabellica

- Status: Proposed
- Date: 2026-12-10

## Context

We want to publish the application in the Microsoft Store ([ADR-0020](0020-microsoft-store-msix.md)). Three problems block the name "Armarium":

- **The Store name is taken.** A Store app name can belong to only one product. "Armarium" is already a published Store app: a genealogy editor by another individual developer. It is also a local-first, round-trip-safe desktop editor under an open source license, so users would confuse the two applications in the Store, on GitHub, and in web searches.
- **A trademark exists.** Armarium S.r.l. (Italy) owns international registration 1701106 for a stylized "armarium" in classes 3, 9, 18, 25, and 35. It is live in Japan and in the United States. Its class 9 goods (spectacles, blank discs, USB flash drives, and others) do not include software. But in Japan they have the similarity group code 11C01, which is also the code of computer programs. So we probably cannot register "Armarium" as our own mark for software in Japan.
- **The cost of a rename grows with time.** The project has few users now (the `armarium` crate has about 50 downloads). Workbook files (`.armsql`) came only in v0.3.0.

On 2026-12-10 the maintainer chose the new name **Tabellica**. It is a coined word from the Latin *tabella* (a small board or tablet, and the root of "table"). Checks on that date:

| Where | Result |
|---|---|
| Microsoft Store | Not used. The name is reserved in Partner Center (2026-12-10). |
| J-PlatPat, USPTO | No mark found (checked by the maintainer). |
| crates.io | `tabellica` is free. |
| GitHub | No repository with this name. |
| Web search | No use of the exact word found. |

## Decision

### 1. One name everywhere

The product name, the crate names, the binary names, the repository, and the documentation use "Tabellica" (in identifiers: `tabellica`).

| Item | Old | New |
|---|---|---|
| Product name | Armarium | Tabellica |
| Crates | `armarium`, `armarium-core`, `armarium-mcp` | `tabellica`, `tabellica-core`, `tabellica-mcp` |
| Binaries | `armarium`, `armarium-mcp` | `tabellica`, `tabellica-mcp` |
| Directories | `crates/armarium-core`, `crates/armarium-mcp` | `crates/tabellica-core`, `crates/tabellica-mcp` |
| Tauri identifier | `app.armarium.desktop` | `app.tabellica.desktop` |
| Config directory | `%APPDATA%\Armarium`, `~/.config/armarium` | `%APPDATA%\Tabellica`, `~/.config/tabellica` |
| Data directory | `%LOCALAPPDATA%\Armarium`, `~/.local/share/armarium` | `%LOCALAPPDATA%\Tabellica`, `~/.local/share/tabellica` |
| Environment variables | `ARMARIUM_CONFIG_DIR`, `ARMARIUM_DATA_DIR`, `ARMARIUM_LOG`, `ARMARIUM_PROFILE` | `TABELLICA_…` with the same suffixes |
| Workbook extension | `.armsql` | `.tabsql` |
| Workbook header | `-- armarium workbook 1` | `-- tabellica workbook 1` |
| Credential Manager service | `Armarium` | `Tabellica` |
| Temporary files | `.<name>.armarium-<pid>-<n>.tmp` | `.<name>.tabellica-<pid>-<n>.tmp` |
| GitHub repository | `a-miyashita/armarium` | `a-miyashita/tabellica` |

The first version with the new name is **0.4.0**.

### 2. Data that users already have keeps working

- **Directories.** When the application or the MCP server starts, and no environment variable sets the directory:
  1. If the new directory does not exist and the old directory exists, rename the old directory to the new one. A rename is atomic, so it is safe when the application and the MCP server start at the same time: the one that loses sees the new directory.
  2. After the data directory moves, change the paths in `workspace.json` that start with the old data directory (extracts and scratch files) to start with the new one.
  3. If the rename fails (for example, a file is open), log a warning and use the old directory for this run. Try again at the next start.
- **Environment variables.** Read `TABELLICA_*` first. If it is not set, read `ARMARIUM_*` and log a warning that the name is deprecated. Remove the old names at 1.0.
- **Workbooks.** Open both `.armsql` and `.tabsql` files, and accept both headers. When Tabellica saves a workbook, it keeps the header line that it read, so an old file stays the same except for the user's changes. A new workbook uses `.tabsql` and the new header. The "Open workbook" dialog shows both extensions.
- **Passwords.** The Windows Credential Manager keeps the passwords of connections under the service name "Armarium". The new service name is "Tabellica". When Tabellica does not find a password under the new name, it reads the old entry, stores the password under the new name, and deletes the old entry. A delete removes both entries.
- **Temporary files.** At start, the cleanup of leftover temporary files finds both the old and the new pattern.

After version 0.4.0, the directories on Windows are not in AppData. See [ADR-0020](0020-microsoft-store-msix.md), section 4.

### 3. Old crates on crates.io

crates.io cannot rename a crate or delete a version.

- Publish `tabellica-core`, `tabellica-mcp`, and `tabellica` 0.4.0. Trusted publishing works per crate, so the first publish is manual, as in [ADR-0015](0015-cargo-install-distribution.md). Then set a trusted publisher on each new crate.
- Publish one last version of each old crate, **0.3.1**, from the `v0.3.0` code. Only the README and the `description` change: they say that the project is now Tabellica and give the install command `cargo install tabellica tabellica-mcp`. Do not yank the old versions, so that existing lock files keep working.

### 4. GitHub repository

Rename the repository to `a-miyashita/tabellica` in the GitHub settings. GitHub redirects the old URLs and Git remotes. After the rename, change the trusted publisher settings on crates.io to the new repository name.

### 5. Installers

- Set the WiX `upgradeCode` in `tauri.conf.json` to the value that the Armarium MSI used. Then the Tabellica MSI is an upgrade of the Armarium MSI: Windows removes Armarium when it installs Tabellica. Check this on a test machine before the release.
- The NSIS installer and the Linux packages are not supported (ADR-0016). Their users uninstall Armarium by hand.

### 6. Documents

- Specifications, the README, code comments, and the UI text use the new name.
- The bodies of Accepted ADRs are not changed (ADR-0001). Their text still says "Armarium". This ADR explains the old name.

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| Keep "Armarium" and use a longer Store name, for example "Armarium Table Editor" | The Store problem goes away. The confusion with the other Armarium app stays, and we cannot get our own mark in Japan. |
| Keep the old names for crates, binaries, and directories, and change only the product name | Less work. But two names for one product confuse users and contributors, and the old name stays visible in every MCP configuration. |
| Move data by copying instead of renaming | A copy is safe when it fails halfway, but it leaves two copies and doubles the disk use of the extracts. A rename does not fail halfway. |
| Rewrite the header of old workbooks on save | The file stays the same for users who also use Git, which is a goal of ADR-0018. Keeping the header is simpler and does not change files without reason. |

## Consequences

- Users of 0.3.x get their workspace, extracts, and workbooks without manual steps. Users who set `ARMARIUM_*` see a warning until they change the variables.
- The code needs a migration step at start, and tests for it. We can remove it at 1.0.
- The MCP configuration of existing users points to `armarium-mcp`. After the upgrade, it does not work until they change it to `tabellica-mcp`. The release notes must say this.
- Links to the old crates and to the old repository URL keep working through the README of the old crates and the GitHub redirect.
- The rename is a large mechanical change (about 750 places in about 100 files). We do it in one pull request, with no other changes.
- Outside the repository, the maintainer must: rename the GitHub repository, publish the new crates for the first time, set the trusted publishers, and publish the 0.3.1 notice versions of the old crates.
