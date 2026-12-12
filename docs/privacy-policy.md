# Tabellica privacy policy

Last updated: 2026-12-12

Tabellica is a desktop application for tabular files. This page tells you what data it uses.

## Summary

Tabellica does not send data to the developer or to any other party. It has no telemetry, no advertising, and no user account.

## Data on your computer

- **Your files.** Tabellica reads and writes only the files that you open or register.
- **Workspace and settings.** Tabellica stores the list of your files and its settings in `%USERPROFILE%\.tabellica\config`.
- **Local data.** Tabellica stores working copies, extracts, scratch files, and logs in `%USERPROFILE%\.tabellica\data`. Extracts can contain data from your databases. They are not encrypted.
- **Passwords.** If you connect to a database, Tabellica stores the password in the Windows Credential Manager. It never writes passwords to its files or logs.

You can delete all of this data: uninstall Tabellica, and then delete the folder `%USERPROFILE%\.tabellica` and the "Tabellica" entries in the Credential Manager.

## Network connections

Tabellica connects to the network only in these cases:

- When you connect to a database (for example, PostgreSQL), Tabellica connects to the server that you set.
- When Windows installs or updates the WebView2 runtime or Tabellica itself (for example, through the Microsoft Store), Microsoft handles that download.

## MCP server

The MCP server (`tabellica-mcp`) gives an AI agent on your computer access to your workspace. The agent, and the AI service that it uses, can receive the data that it reads through the server. Their privacy policies apply to that data. Use the `--read-only` and `--allow-dir` options to limit the access.

## Contact

Open an issue at https://github.com/a-miyashita/tabellica/issues.
