import shlex
import sys

import iterm2


async def main(connection):
    mode, directory, editing = sys.argv[1:]
    app = await iterm2.async_get_app(connection)
    window = app.current_terminal_window
    profile = iterm2.LocalWriteOnlyProfile()
    profile.set_initial_directory_mode(iterm2.InitialWorkingDirectory.INITIAL_WORKING_DIRECTORY_CUSTOM)
    profile.set_custom_directory(directory)

    if editing == "editor":
        # iTerm's process launch field uses a command line. The selected paths
        # remain in the JSON file passed via the working directory.
        profile.set_use_custom_command("Yes")
        profile.set_command(shlex.join([sys.executable, "./edit.py"]))

    if mode == "window" or (mode == "tab" and window is None):
        window = await iterm2.Window.async_create(connection, profile_customizations=profile)
    elif mode == "tab":
        await window.async_create_tab(profile_customizations=profile)
    else:
        if window is None or window.current_tab is None or window.current_tab.current_session is None:
            raise RuntimeError("No active iTerm session")
        await window.current_tab.current_session.async_split_pane(
            vertical=mode == "split-v", profile_customizations=profile
        )
    if window is not None:
        await window.async_activate()
    await app.async_activate()


iterm2.run_until_complete(main)

