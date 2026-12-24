# Open With App

Native Rust port of the [pinned Open With App extension](https://github.com/raycast/extensions/tree/459326f4f557692a79246dba2d013746f56d724b/extensions/open-with-app) for Tezbar beta.24. Select one or more files in Finder or File Explorer and run **Open With…**. Search the installed app list, then choose an app to open the selection. Recent apps are ordered first for the same set of file extensions.

The port uses Tezbar’s installed-app catalog and remembers application IDs by file extension. Bloom integration and the upstream compatible-app recommendations remain outside this port. The command keeps the chooser available after opening files so it can report partial success.

Run `cargo test --offline --locked -j1` and build the port. `python test_protocol.py` exercises the real binary using synthetic file selection and app-opening requests. Opening real apps through the desktop UI remains unverified.
