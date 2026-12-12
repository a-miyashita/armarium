# Armarium is now Tabellica

This project has a new name: **Tabellica**. Version 0.3.1 is the last version with the name Armarium.
It has the same code as version 0.3.0. New versions come only under the new name.

| Old crate | New crate |
|---|---|
| `armarium` | [`tabellica`](https://crates.io/crates/tabellica) |
| `armarium-mcp` | [`tabellica-mcp`](https://crates.io/crates/tabellica-mcp) |
| `armarium-core` | [`tabellica-core`](https://crates.io/crates/tabellica-core) |

## Move to Tabellica

Close Armarium and stop its MCP server. Then run:

```sh
cargo uninstall armarium armarium-mcp
cargo install tabellica tabellica-mcp
```

If you installed only one of the two old crates, give only that name to `cargo uninstall`.

- At the first start, Tabellica moves your workspace, your extracts, and your saved passwords.
- Tabellica opens your `.armsql` workbooks.
- If you use an MCP client, change `armarium-mcp` to `tabellica-mcp` in its configuration.

For the Windows installer and more information, see the
[Tabellica repository](https://github.com/a-miyashita/tabellica#moving-from-armarium).

## License

MIT.
