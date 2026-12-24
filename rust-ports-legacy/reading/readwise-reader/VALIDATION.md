# Readwise Reader validation

The Apple Silicon fixture uses a loopback HTTP provider and a synthetic token. The cancellation case confirms that replaying a form action sends no further requests after the fixture has accepted two POSTs. The partial-error case checks that a new form retains the unconfirmed and unattempted URLs. After a successful save, the worker uses fresh field IDs so beta.24 clears the previous input. The fixture resubmits the old field values to the fresh action and confirms that the provider receives no additional request.

The default-feature ZIP was imported into the released Tezbar 0.3.0-beta.24 host using a disposable profile. See [the import receipt](beta24-macos-import.json) and [the fixture evidence](fixture-evidence.json).

Live selection and active-browser focus from the desktop launcher remain unverified. If either is unavailable, enter the URL explicitly in **Save Link** or copy it and invoke **Save Clipboard** yourself.
