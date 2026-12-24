# Stage the local Windows x64 CPU build. No package installation or network access.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RuntimeDir,
    [Parameter(Mandatory)][string]$Destination,
    [string]$BuildDir = (Join-Path $PSScriptRoot 'target\release')
)
$ErrorActionPreference = 'Stop'

# SHA-256 from the trusted onnxruntime 1.28.0 Windows wheel RECORD.
$runtime = [ordered]@{
    'capi\onnxruntime.dll' = '6788050502EEB1317E359C84339A6B7D67635E96E231794F4E608C1C00AAE058'
    'capi\onnxruntime_providers_shared.dll' = '380F1B47BFBC7164742F9C6BEDCD76F43768B1062968CC4BD9974F721BCA6894'
    'LICENSE' = 'C250D6278F0B47A6439FB7592B08B58A55EB9F535AA49A1DB63211C3F982B674'
    'ThirdPartyNotices.txt' = 'FB0AF774B4D7CFFC5B9D046F2AAEADE2F37DF2F80ABF8033C95DFFFCC77A8866'
    'Privacy.md' = 'BFB7712B075F3F07E3EBEE5DC2A296D1DE32DBF71AD28663F73D1538CB6C3B08'
}
if (Test-Path -LiteralPath $Destination) { throw 'Choose a fresh destination.' }
$files = [ordered]@{}
foreach ($name in 'utterleaf-rs.exe','utterleaf-rs-cli.exe') {
    $files[$name] = Join-Path $BuildDir $name
}
$files['PREVIEW.md'] = Join-Path $PSScriptRoot 'PREVIEW.md'
foreach ($name in 'LICENSE','NOTICE') {
    $files[$name] = Join-Path (Split-Path -Parent $PSScriptRoot) $name
}
foreach ($name in $runtime.Keys) {
    $source = Join-Path $RuntimeDir $name
    if ((Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ne $runtime[$name]) {
        throw "Unexpected ONNX Runtime 1.28.0 file: $name"
    }
    $relative = if ($name.EndsWith('.dll')) { Split-Path -Leaf $name } else { "licenses\onnxruntime\$name" }
    $files[$relative] = $source
}
foreach ($source in $files.Values) {
    if (!(Test-Path -LiteralPath $source -PathType Leaf)) { throw "Missing input: $source" }
}

$stage = (New-Item -ItemType Directory -Path $Destination).FullName
New-Item -ItemType Directory -Path (Join-Path $stage 'licenses\onnxruntime') | Out-Null
foreach ($name in $files.Keys) {
    Copy-Item -LiteralPath $files[$name] -Destination (Join-Path $stage $name)
}
@"
ONNX Runtime 1.28.0 (Windows x64 CPU)
See licenses/onnxruntime/LICENSE, ThirdPartyNotices.txt and Privacy.md in that folder.
Speech models are separate and are not included in this folder.
"@ | Set-Content -LiteralPath (Join-Path $stage 'THIRD-PARTY-NOTICES.md') -Encoding ASCII
$checksums = foreach ($name in @($files.Keys) + 'THIRD-PARTY-NOTICES.md') {
    $hash = (Get-FileHash -LiteralPath (Join-Path $stage $name) -Algorithm SHA256).Hash
    "$hash  $($name.Replace('\','/'))"
}
$checksums | Set-Content -LiteralPath (Join-Path $stage 'SHA256SUMS.txt') -Encoding ASCII
Write-Output $stage
