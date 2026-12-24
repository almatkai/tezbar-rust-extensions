# packages-b

Thirteen native Rust extensions for package registries and developer catalogs. Everything they
share is in `src/kit.rs`: search lists, sub-screens with their own filter, cached catalogs,
version order. They run on Windows and macOS, and nothing in the code is specific to a system.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| awesome-mac | `searchAwesomeMac` | none | Reads the README of the Awesome Mac repository, keeps it for 12 hours and shows the saved list when an update fails |
| bundlephobia-search | `index` | none | Finds packages through the npm registry; sizes come from Bundlephobia, which can take a minute for a package it has not measured yet |
| cratecast | `index` | none | crates.io search. "View Symbols" reads the item index of the crate's docs.rs pages |
| go-package-search | `index` | none | pkg.go.dev JSON API. A row that opens the search on the website is always there |
| libraries-io | `search-packages`, `show-platforms`, `show-subscriptions` | free Libraries.io API key | Without a key each command explains where to get one and offers Open Settings |
| maven-central-repository | `search-maven-central-repository` | none | Dependency text for ten build tools and formats |
| php-toolbox | `timestamps`, `php-date-formats` | none | Works offline. `timestamps` reads the clipboard text when it opens and uses it only if it is a timestamp |
| quicktype | `index` | none | Works offline. A generator of our own, not the quicktype library |
| react-native-directory | `search-libraries` | none | The sort or filter choice and the details panel are remembered |
| search-composer-packagist | `composer` | none | Packagist's public search API |
| search-rubygems | `index` | none | Search, links, Gemfile line and gem details |
| swift-package-index | `index` | none | Reads the search page of the website |
| wordpress-plugins | `index` | none | wordpress.org plugin API, with every released version |

## Sources that differ from the original

- **Packagist**: the Algolia key inside the original is refused (HTTP 403, "Invalid Application-ID
  or API key"). The port uses `packagist.org/search.json`.
- **Bundlephobia**: npms.io still answers, but with old data (React 18.2.0 from 2022), so names
  come from the npm registry.
- **pkg.go.dev**: the JSON API replaces reading the HTML page. Searches that nobody made recently
  took 22 to 29 seconds.
- **Maven Central**: pages open on `central.sonatype.com`.

## Gaps

- **quicktype** accepts JSON samples up to 500 KB. It does not detect enums, dates or UUIDs, and
  the TypeScript, Flow and JavaScript code does not check values at run time. Lists of mixed
  values have a dynamic type in languages without unions. A Go struct tag cannot hold keys with a
  comma, quote or backslash; such fields are marked with a comment and left out of the JSON.
- **quicktype, what was checked**: Python and JavaScript code was run and gives the sample back.
  TypeScript passes `tsc --strict`, Java compiles against stand-ins for Jackson, and gofmt and rustfmt
  accept the Go and Rust code, which was not compiled. The other thirteen languages were checked only
  by unit tests on the generated text and by reading, because no compiler for them was at hand.
- **libraries-io** was tested only against synthetic answers with the fields the original reads.
  The live service refuses a wrong key with 403; no real key was used.
- The app does not let a command change the text in its search field. After "Search Group ID" in
  Maven Central or "Add to Input" in PHP date formats the field still shows the old text; the list
  heading or the "Your Input" row shows what is in effect.
- **react-native-directory** shows the author on its own screen, "Show Details with Author",
  because that takes one more request per library.
- **cratecast** has no symbols for crates that docs.rs did not build.
