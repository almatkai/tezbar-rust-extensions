# Open in Visual Studio Code

Native beta.24 port of the [pinned Store extension](https://github.com/raycast/extensions/tree/459326f4f557692a79246dba2d013746f56d724b/extensions/open-in-visual-studio-code). The `index` command opens selected files and folders in Visual Studio Code, VS Code Insiders, VSCodium, or Cursor. With an empty selection, it asks Tezbar for the current Finder or File Explorer folder. Select the editor variant in extension settings.

The extension uses Tezbar’s app catalog and file selection APIs. On Windows the selected editor needs a standard Start menu entry. On macOS discovery uses its application bundle ID. An editor missing from the catalog produces an error so the command can be retried after installation. The port reports how many files opened if a batch is partially successful.

`cargo test --offline --locked -j1` checks catalog matching. After building, `python test_protocol.py` exercises selected paths, the current-folder request, missing applications, and partial failures. Opening a real application and Finder Automation permission still need desktop verification.
