# fun-03

Seven Raycast extensions in native Rust, all for Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| ai-agency | `ai-agency`, `refresh-agents` | connection for the first use | Browses, copies and opens the prompts of the public agency-agents collection. |
| chuck-norris-facts | `chuck-norris-facts` | connection | One fact from api.chucknorris.io, from a category or from all. |
| claude-artifacts | `search-artifacts`, `doctor` | Claude Code; its hook for new artifacts needs a shell, jq and perl | Lists the artifacts that Claude Code published, and checks and repairs the list. |
| designer-excuses | `designer-excuses` | connection for the first use | Pastes a random excuse. |
| learning-snacks | `learning-snacks` | an AI provider in Tezbar, a topic in the settings | Short quizzes with statistics. |
| slowed-reverb | `generate-slowed`, `generate-reverb`, `generate-slowed-reverb`, `generate-nightcore`, `process-audio` | SoX | Writes a new file beside the original, which is never changed. |
| tails | `download-media`, `download-history`, `quick-download`, `menu-bar` | own API key of a Tails server | Downloads video, music and pictures from a link. |

Dropped:

- **number-facts**: numbersapi.com is gone. It timed out from two networks and from all 8 nodes of
  check-host.net, over HTTP and on the bare port. Public lists name it as discontinued since 2026.
- **rednote-viewer**: posts of RedNote cannot be read without signing in any more. Public post pages lead
  to a login error (code 300011) from two networks, robots.txt excludes them, and the original needs the
  user's login cookie with forged signatures.

The excuses and the prompts are not part of the lane. The excuses are read from a fixed revision of
Raycast's public repository, the prompts from the collection's own repository on GitHub, and both are kept.

## What differs

- **ai-agency**: one archive is loaded instead of a list and an archive. If an update fails, the saved
  prompts stay. Pictures inside a prompt are shown as links; the copied text is unchanged.
- **claude-artifacts**: the original worked only on macOS in practice. The missing artifacts are added by
  the extension itself, so this step needs no jq or perl. It asks first, keeps a copy of the old file and
  leaves existing entries alone. The doctor tries the hook in a temporary home folder, never in the real one.
- **learning-snacks**: the topic is changed in the settings.
- **slowed-reverb**: SoX is started with a list of arguments and works in a folder of its own. An existing
  file is never replaced; a number is added to the new name.
- **tails**: the routes the original used answer 404. The port uses the documented `/v1` interface. It has
  no free trial without a key. The menu shows the credits that are left instead of a used share. The key
  is sent only to the Tails server, not to the addresses of the files. For the menu it is kept encrypted
  by the system.

## Checked

`python rust-ports-wave17/tools/remote.py fun-03` passed on macOS and Windows on 25 December 2026.

The tests use a local server, Python stand-ins for SoX and the shell, and synthetic clipboard, selection,
AI, dialog, notification and menu calls. A few public requests confirmed the answers of api.chucknorris.io,
the archive of the prompts, the file of the excuses, and the public description of the Tails interface.

## Gaps

- **slowed-reverb**: the output folder is typed, because Tezbar's file field chooses files only. A command
  has to finish within five minutes.
- **tails**: a download has to finish within five minutes, and its progress is not shown. "Copy Download
  URL" has the server prepare the file first, also for pictures. The menu icon does not change its colour.
- **learning-snacks**: Tezbar does not pass on how creative the AI should be, and an answer has to come
  within 60 seconds.
- **claude-artifacts**: on Windows the lock of the list may not hold back the hook's perl from Git Bash. The
  file is therefore checked for changes right before it is replaced.
- Nothing was tried in the app itself, with a real Tails key, with the real SoX, or with the hook of a
  real Claude Code.
