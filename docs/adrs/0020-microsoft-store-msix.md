# ADR-0020: Distribute through the Microsoft Store as an MSIX package

- Status: Proposed
- Date: 2026-12-10

## Context

[ADR-0016](0016-installers-and-code-signing.md) gives an unsigned MSI. Windows shows a SmartScreen warning for it, and some users and companies do not install unsigned software. A code signing certificate costs money every year.

The Microsoft Store changes this:

- Registration as an individual developer is free (since 2025). Registration as a company is free too (since May 2026).
- The Store **signs MSIX packages** when it publishes them. We do not need a certificate.
- The Store does **not** sign MSI or EXE installers. For those, we must sign with a certificate from a CA in the Microsoft Trusted Root Program. So an MSI in the Store does not remove the certificate cost.
- The Store updates the application automatically.

The name "Tabellica" is reserved in Partner Center since 2026-12-10 ([ADR-0019](0019-rename-to-tabellica.md)). A reserved name is released after three months without a submission, so the first submission must be before about 2027-03-10.

Facts about Tabellica that affect packaging:

- The Tauri 2 bundler makes MSI and NSIS installers. It does not make MSIX.
- The application starts `tabellica-mcp` from the directory of its own executable (the sidecar, ADR-0016).
- An MCP client (for example, Claude Desktop) starts `tabellica-mcp` with a command in its configuration file. Today the documentation gives the full path in `C:\Program Files\…`. An MSIX package is installed in `C:\Program Files\WindowsApps\<package full name>\`. Users cannot easily open this directory, and its name changes with each version.

## Decision

### 1. Add an MSIX package for the Store

- The release workflow makes an unsigned `.msix` file from the release build with `scripts/make-msix.ps1`, which runs `makeappx.exe` from the Windows SDK (it is on the `windows-latest` runner). We write the `AppxManifest.xml` ourselves and keep it in `src-tauri/msix/`. The product identity from Partner Center is in `src-tauri/msix/identity.json`. While it is empty, the script makes no package and the workflow continues.
- The package contains `tabellica.exe`, `tabellica-mcp.exe`, the visual assets (logos made from `src-tauri/icons`), and `THIRD-PARTY-NOTICES.txt`.
- Both executables link the C runtime statically. A test in Windows Sandbox on 2026-12-12 showed that `tabellica-mcp.exe` did not start without `VCRUNTIME140.dll`, which a clean Windows does not have.
- The workflow keeps the `.msix` file as a workflow artifact (`tabellica-msix`), not as a file of the GitHub Release. The maintainer downloads it and uploads it to Partner Center. The Store signs it. We do not offer the unsigned `.msix` for download, because Windows does not install an unsigned MSIX.
- To test a package before submission, the maintainer signs a local copy with a self-signed test certificate. The test certificate is never published.

### 2. Manifest

- `Identity`: `Name` and `Publisher` are the values that Partner Center gives under "Product identity". `Version` is the version in `tauri.conf.json` with a fourth part `0` (the Store requires `0` there), for example `0.4.0.0`. The script makes it, so it cannot differ from the crate version.
- Target `Windows.Desktop`, minimum version 10.0.17763.0 (Windows 10, version 1809), which is the minimum of WebView2.
- Capability `runFullTrust`. Tabellica is a normal desktop application, and it reads and writes files that the user chooses.
- One `Application` element (`Tabellica`, in the Start menu) with one **App Execution Alias**: `tabellica-mcp.exe`, which starts `tabellica-mcp.exe`.
  - Windows puts aliases in `%LOCALAPPDATA%\Microsoft\WindowsApps`, which is in `PATH`. So an MCP configuration can use the command `tabellica-mcp` with no path, and it continues to work after a Store update.
  - The MCP server is not a second `Application`. It needs `AppListEntry="none"`, and Partner Center refused such a "headless" app on 2026-12-12.
  - An `Application` can declare only one alias extension (Windows refused two on 2026-12-12). So the GUI has no alias. Users start it from the Start menu.

### 3. MCP configuration

- The documentation gives the Store form first:

  ```json
  { "mcpServers": { "tabellica": { "command": "tabellica-mcp", "args": [] } } }
  ```

- The MSI and `cargo install` forms (a full path, or the Cargo bin directory) stay in the documentation as other cases.
- The planned "Settings → MCP" button (spec 08) writes `tabellica-mcp` when the application runs from a package, and the full path otherwise.

### 4. Data directories

Windows redirects the AppData writes of a packaged desktop application to a private directory of the package, and deletes that directory on uninstall. A test on 2026-12-12 showed this with version 0.4.0: the application moved `%APPDATA%\Armarium` and `%LOCALAPPDATA%\Armarium` into the private directory. So the user loses the data on uninstall, and the MSI and `cargo install` forms cannot see it.

- On Windows, every form of installation uses `%USERPROFILE%\.tabellica\config` and `%USERPROFILE%\.tabellica\data`. Windows does not redirect these directories.
- At start, Tabellica moves the old `Tabellica` (0.4.0) or `Armarium` directories from AppData.
- Linux does not change.

### 5. Things to check before the first submission

These are not known for certain. Check them with a test package. If one fails, amend this ADR.

- **Data directories.** Check that a packaged application moves the old directories out of AppData, and that the application, `tabellica-mcp` (through its alias), and an unpackaged build use the same `workspace.json`.
- **WebView2.** Check that the application starts on a clean Windows 10 machine where WebView2 is installed only by Edge. If it is not reliable, add the WebView2 runtime as a dependency in the manifest, or start the WebView2 bootstrapper from the application.
- **Standard input and output through the alias.** Check that an MCP client can start `tabellica-mcp` through its alias and talk to it over stdio. If not, mark the application as a console application (`desktop4:Subsystem="console"`).
- **Files in the user's folders.** Check that open, save, and the file monitor (workbooks, ADR-0018) work for files outside the package.

### 6. Store listing

- Category: Developer tools (or Productivity). Price: free.
- A privacy policy page is required because the application can store connection details for remote databases (ADR-0017). The page is [docs/privacy-policy.md](../privacy-policy.md). Publish it with GitHub Pages, or give its GitHub URL. It says that Tabellica sends no data to us and has no telemetry.
- Screenshots, a description, and the IARC age rating questionnaire are done by the maintainer in Partner Center.

### 7. Other ways to install

The MSI on GitHub Releases and `cargo install` stay (ADR-0016, ADR-0015). The MSI stays unsigned. The README lists the Store first.

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| Keep the directories in AppData and turn off file system virtualization in the manifest | No code change. But it needs the restricted capability `unvirtualizedResources`, which Store certification can refuse, and it does not work before Windows 10 version 2004. |
| Submit the existing MSI to the Store | No packaging work. But we must sign the MSI and its executables with a paid certificate, and the Store does not update an MSI app automatically. |
| Use the MSIX Packaging Tool to convert the MSI | It works by hand, but it is hard to run in CI, and the result is less clear than a manifest that we keep in the repository. |
| Wait for MSIX support in the Tauri bundler | No date is announced. The reserved name expires in three months. |
| Do not give an alias for the MCP server, and tell users to find the package path | The path changes with every update, so every MCP configuration breaks after an update. |

## Consequences

- Windows users can install Tabellica with no SmartScreen warning and no certificate cost. The Store updates it.
- We keep and test one more file format (`AppxManifest.xml` and the MSIX build step) in addition to the MSI.
- The first submission is manual: the maintainer uploads the package and fills in the listing. Later we can use the Microsoft Store submission API in the release workflow.
- Store certification can take several business days, so a Store release comes later than the GitHub Release.
- ADR-0016 stays valid for the MSI and the other files. It gets an amendment that points to this ADR.
