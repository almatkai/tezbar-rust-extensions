# Tasks and planning ports for Tezbar beta.24

The three process extensions preserve the Store identities and all 20 ordinary command IDs and modes recorded in [source-pins.json](source-pins.json). The pinned icon assets are distributed under the [Raycast repository license](licenses/RAYCAST-MIT.txt).

| Extension | Platforms | Authentication |
| --- | --- | --- |
| Todo List | Windows and macOS. Menu bar on macOS. | Local storage only. |
| TickTick | Windows and macOS | Enter a personal API token from the TickTick web app under Settings, Account, API Token. An OAuth access token obtained for your own account also works with the appropriate task scopes. |
| Things | macOS | Select the installed Things or Things Beta app. Grant macOS Automation permission for native lists, search and status changes. For an existing item's edit form, use your Things URL token from Things Settings, General, Enable Things URLs, Manage. |

## Workflow coverage and differences

- **Todo List** supports create, edit, complete/reopen, pin/unpin, delete, title search, tag filtering, due dates, priorities and the menu overview. Import accepts the pinned three-section backup and older two-section JSON. Import validates before replacing the list and records the previous tasks under the SDK store's `beforeImport` key. Export uses a new absolute file path and refuses to overwrite. This port uses a form for adding a task and leaves Raycast confetti, natural-language parsing, and the menu's launcher shortcut out. The native menu displays up to 100 entries.
- **TickTick** supports Today, Next 7 Days, Inbox, provider-backed keyword search, create, quick add, update, complete and delete. The date views use the local calendar, and the normal filter endpoint returns at most 200 tasks. Search makes a separate provider request. An explicit Inbox Project ID can be set when the account needs an override for the `inbox` alias. The provider-backed workflow requires a user token because the original macOS AppleScript integration is replaced with the Open API on both platforms. Raycast AI, app-side quick-add NLP, clipboard/selection title autofill, and the app's full smart-list grouping are outside this port. Real API acceptance, including use of the Inbox alias in filter and create for a live account, remains unverified. [TickTick Open API](https://developer.ticktick.com/docs/index.html#/openapi)
- **Things** supports five native lists, Quick Find across areas, projects and open to-dos, creation of to-dos and projects with initial to-dos, Quick Add, and the Today menu. The edit form sends documented URL requests for title, notes, schedule, deadline, tags, destination and appended checklist items where applicable. It reports OS delivery to Things. Completion, cancellation and reopening via macOS automation check the returned status. This port omits the unofficial database reader, Raycast AI, heading management, and the full contextual menu from the pin. Real Apple events and confirmation of URL execution inside Things still need macOS acceptance. [Things scripting](https://culturedcode.com/things/support/articles/4562654/) · [Things URL scheme](https://culturedcode.com/things/support/articles/2803573/)

## Local verification

From this directory, point `CARGO_TARGET_DIR` at an existing build cache if available. The crate profiles disable incremental output and debug info.

~~~shell
cargo test -j1 --locked --features fixture-network
cargo build -j1 --locked --features fixture-network --bins --example ticktick_loopback
python tests/protocol.py target/debug
node tests/things_bridge.mjs
~~~

Pass the corresponding debug directory to `tests/protocol.py` if using a shared cache. The TickTick fixture enables a separate example executable that requires a literal IPv4 loopback address. The three product binaries retain their normal transports. Tests use synthetic accounts and disposable directories. The Things bridge test mocks Apple events, with no requirement for an installed Things app or a user profile.
