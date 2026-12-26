# documentation-03

Seven extensions that work with a web service, for Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Scrapbox Search | `index` | Name of a project; the session cookie for a private one | Recent titles stay available while the network is away. |
| Zeabur | `manage-projects`, `manage-servers`, `deploy-project`, `search-templates`, `search-documentation`, `send-email`, `menu-bar-projects`, `menu-bar-deployment` | API key; another one for email. Templates, documentation and uploads need none | Two items for the menu bar (the notification area on Windows). |
| Whisper | `whisper`, `whisper-form`, `whisper-selection`, `retrieve-secret` | None; optionally an own server | Shares a secret as an encrypted link. |
| Farcaster | `search-trending-casts`, `search-profiles` | API key of Neynar | Trending casts, profiles and the casts of a person. |
| awork | `projects`, `tasks`, `newTasks`, `myTasks`, `privateTasks`, `createTask`, `logTime`, `newAiThread` | Client ID and secret of an application that the user registers in their awork | Projects, tasks and logged time. |
| mailboxlayer | `validate-email-address` | Access key | Checks one mail address. |
| Twitch Logs | `index` | None | Messages of one person in one channel during one month of this year. |

A change in an account is sent once. When it fails, the extension says so and does not send it again. The one exception is awork refusing an expired token: then nothing was changed, so the token is renewed and the change is sent once more.

## Things to know

- **Whisper**: the text is encrypted on this computer, and the key stays behind the `#` of the link, which is never sent. The format is checked against vectors made with Node.js. Copied links and secrets go to the normal clipboard, so **a clipboard history can keep them**. A secret that works only once is destroyed on the server when it is revealed. The extension asks first, fetches it once and keeps it on the screen when copying, pasting or decrypting fails.
- **mailboxlayer** accepts its key only inside the address of the request. That address is never shown or logged, and only HTTPS is used, which every plan includes.
- **Zeabur**: before a folder is uploaded, a page lists the files and names those that may hold passwords, such as `.env`. They are sent unless the `.gitignore` at the top of the folder names them. Links are not followed, and the limits are 20,000 files and 200 MB. The key of a menu bar item is kept encrypted until the item is removed.

## Dropped

- **Deta Space**: the service is gone. On 25 December 2026 all its addresses answered HTTP 530 (error 1016), `web.deta.sh` and `database.deta.sh` did not exist in the DNS, and the last eight copies in the web archive, from 1 June to 27 July 2026, show the same error.
- The command `ai-hub` of **Zeabur**: Zeabur shut its AI Hub down, see its [changelog of 22 September 2026](https://zeabur.com/en-US/changelogs/aihub-shutdown), and its interface no longer knows the fields.

## Services

Checked with a few public requests on 25 December 2026, without any account.

- Scrapbox, the Twitch log service, and Zeabur's templates and documentation list answered with data.
- Zeabur's interface accepted the form of the questions. Changes were not sent.
- Neynar, mailboxlayer and awork answered and refused a missing or made-up key.
- The Whisper server answered that a made-up secret does not exist.

## Differences from the original

- **Scrapbox Search**: the cookie is a password setting, may stay empty for public projects, and goes only to `scrapbox.io`.
- **Zeabur** asks before it restarts, redeploys or suspends a service, and shows the projects of a server as a list. The menu bar items refresh every 10 and every 5 minutes.
- **Whisper**: when the key of a link is wrong, the encrypted text stays and another key can be tried. When a new link cannot be copied, the form shows it.
- **Farcaster** sends the key in the documented header, uses no fixed viewer, and opens Solana wallets on the right page. Only a search made of numbers looks for FIDs.
- **awork** signs in with the redirect address in the new setting `redirectUrl`; the user pastes the address that the browser shows at the end. The client secret is no longer part of the sign-in address. Forms open in the same window. When saving an edit fails half-way, the next try sends only what is missing.
- **mailboxlayer** has no switch for plain HTTP.

## Gaps

- Nothing was tried with a real account of Zeabur, awork, Neynar or mailboxlayer, nor with a private Scrapbox project. No secret was shared through the real Whisper server. The tests use a local server with invented answers.
- **Twitch Logs** shows the newest 5,000 messages of a month.
- **awork** does not keep drafts of its forms.
- The real clipboard, the browser, the menu bar and the look of the screens in Tezbar were not checked.
