# mail-and-images

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Mailsy | `mailsy` | None | Creates a Mail.tm address on first use, lists, opens and deletes messages, copies the address or password, logs out, deletes the mailbox. |
| TempMail | `tempmail`, `reset` | None | The same service with random or chosen addresses, an expiry time, a check for new mail every 10 seconds, and downloads of messages and attachments. |
| Google Lens | `search-image-with-google-lens` | None | Uses the picture selected in the file manager, or a marked part of the screen. |
| YouTube Companion | `play-without-playlist`, `search-with-youtube`, `open-subscriptions` | None | The first two read the clipboard. |
| Imgur | `index`, `view-images` | Client ID (a shared one is preset) | Anonymous uploads, albums, history with search, download, delete links and deletion. |

## Behaviour worth knowing

- Messages are converted to text by `src/html_text.rs`. Scripts, styles, hidden parts and
  pictures are dropped, nothing is fetched, and a link shows its real host. "Open Text in
  Browser" opens a page made from that text, not the original HTML.
- The generated mailbox password and token are kept in the extension's private data folder,
  because the mailbox cannot be opened without them. Imgur delete codes are kept there too.
- A new address is created and saved before the old mailbox is deleted.
- Every Imgur upload asks first and says that the file leaves the computer. Google Lens asks
  too. Its `turnOffUploadAlert` setting silences only screenshots: a selected file may be an old
  selection in another window, so it is always confirmed by name.
- Google Lens pictures go through `google-lens.yencheng.dev`, the server of the original
  extension's author. It offers no delete link.

## Gaps

- On 2026-12-23 `GET https://api.mail.tm/domains` answered 200 with an empty list, so Mail.tm
  could not give out addresses. Both mail extensions say so and offer Refresh. Their mail
  functions were tested only against the local fixture server.
- No image was uploaded to Imgur or the Lens server. Checked with one read-only request each:
  Imgur accepts the preset Client ID, the Lens server is up, and Google Lens accepts a picture by
  address.
- Quick Look previews are replaced by the message screen and by downloads. TempMail downloads an
  attachment when asked, not when the message is opened.
- At most 100 messages are listed.
- macOS code exists (Google Lens uses `screencapture`) but was not compiled or tested here.
