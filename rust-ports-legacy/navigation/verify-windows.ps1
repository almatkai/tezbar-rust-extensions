$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot 'target'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'

function Invoke-LocalCargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed with exit code $LASTEXITCODE" }
}

foreach ($manifest in 'Cargo.toml', 'find-website/Cargo.toml', 'mastodon-search/Cargo.toml') {
    Invoke-LocalCargo test --locked -j1 --manifest-path $manifest
}

$targets = [ordered]@{
    'quick-event' = 'Cargo.toml'
    'raindrop-io' = 'Cargo.toml'
    'find-website' = 'find-website/Cargo.toml'
    'mastodon-search' = 'mastodon-search/Cargo.toml'
}
foreach ($bin in $targets.Keys) {
    Invoke-LocalCargo rustc --locked -j1 --manifest-path $targets[$bin] --bin $bin '--' -C strip=symbols -C link-arg=/DEBUG:NONE
}

Invoke-LocalCargo rustc --locked -j1 --features qa --bin raindrop-fixture '--' -C strip=symbols -C link-arg=/DEBUG:NONE
Invoke-LocalCargo rustc --locked -j1 --manifest-path mastodon-search/Cargo.toml --features qa --example mastodon-fixture '--' -C strip=symbols -C link-arg=/DEBUG:NONE
& python tests/protocol.py
if ($LASTEXITCODE -ne 0) { throw "Protocol tests failed with exit code $LASTEXITCODE" }
