# capture

Ten extensions for getting something into, or out of, a mailbox, calendar, address book or notes
service. Checked on Windows with unit tests and with protocol tests against a synthetic host and a
local fake server. No request was made with a real account or key, on either system. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| otp-inbox | OTP Inbox | Own Google OAuth client of the type "Desktop app", Gmail API enabled | Reads the ten newest messages, shows codes from the last ten minutes. Paste, copy, read the message. Mail is never written to disk. |
| google-contacts | Search Contacts, Quick Add Contact, Create Contact | Same kind of client, People API enabled | List, detail and grid view, labels, star, edit, delete. Edits send only the changed fields. Quick Add needs a sign-in made in one of the other two commands. |
| luma | Discover Events, Search Events | None | Places by area, their events, search by word. |
| morgen-calendar | Create Event, Events, Create Task, Tasks | Morgen API key | Refreshing by itself is answered from memory for a minute, because Morgen allows few requests. |
| keep-md | Search Bookmarks, Save Bookmark | Keep.md API key | Edit, archive, connection check. Save Bookmark takes an address from the clipboard, never other text. |
| memo-to-flomo | Send Memo | Personal flomo API address | Tags with a history that can be cleared. |
| napkin | Generate Visual | Napkin API key | PNG, SVG or PowerPoint. Preview, save, copy, show the file. |
| fleeting | Start Meeting, Block Calendar, Quick Meeting | None | Favorites. Google Calendar, Outlook or an .ics file in Downloads. |
| fibery-quick-capture | Create Task | Fibery workspace and API token | Databases and fields come from the schema of the workspace. The last database is remembered. |
| cognimemo | Add Memory, Search Memories | CogniMemo API key | Uses the current API of the service; see Gaps. |

The Google client secret and sign-in tokens are encrypted on Windows and meant for the login keychain
on macOS. Everything else that is saved is a preference or a remembered choice.

## Gaps

- **cognimemo**: the three endpoints the original calls (`/v1/projects`, `/v1/documents`,
  `/v1/search`) answer 404. The service is up and offers a new API with memory banks, which this port
  uses. A public request without a valid key answers 401; saving and searching were tested against
  the local fake server only. "All Projects" searches the ten most recently used banks.
- **otp-inbox, google-contacts**: the iOS client of the original cannot return to an address on this
  computer, so a "Desktop app" client and its secret are needed. Existing sign-ins are not taken over.
- **google-contacts**: at most 300 people are listed at a time; search covers all of them.
- **luma**: a search shows the first page of results.
- **fibery-quick-capture**: a linked field offers its first 100 entries. A half-filled form is not
  kept when the window closes.
- **memo-to-flomo**: lists are not continued automatically while typing.
- **napkin**: previews are left out above about 1.4 MB in total. The files can still be saved and copied.
- **fleeting**: the calendar is chosen with one of three actions, not with a field. Google and Outlook
  links cannot mark an event as private, and Outlook links cannot repeat, so a repeating Outlook
  event is saved as a file.
- Raycast AI tools are not ported. Drafts, favorites and histories saved in Raycast are not taken over.
