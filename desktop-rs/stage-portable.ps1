# Stage the local Windows x64 CPU build. No package installation or network access.
# -ModelDir (the Parakeet v2 folder) and -VcRuntimeDir make the folder standalone:
# nothing to install or download on the target PC.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RuntimeDir,
    [Parameter(Mandatory)][string]$Destination,
    [string]$BuildDir = (Join-Path $PSScriptRoot 'target\release'),
    [string]$ModelDir,
    [string]$VcRuntimeDir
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
if ($VcRuntimeDir) {
    foreach ($name in 'msvcp140.dll','msvcp140_1.dll','vcruntime140.dll','vcruntime140_1.dll') {
        $source = Join-Path $VcRuntimeDir $name
        $signature = Get-AuthenticodeSignature -LiteralPath $source
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
            throw "Not a Microsoft-signed runtime file: $name"
        }
        # PE header: the machine field must say x64 (0x8664).
        $bytes = [IO.File]::ReadAllBytes($source)
        if ([BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 0x3C) + 4) -ne 0x8664) {
            throw "Not an x64 runtime file: $name"
        }
        $files[$name] = $source
    }
}
if ($ModelDir) {
    # SHA-256 from istupakov/parakeet-tdt-0.6b-v2-onnx at onnx-asr-v0.13.
    $model = [ordered]@{
        'config.json' = '666903C76B9798CAF2C210AFD4F6CD60B08A8DBF9800EC8D7A3BC0D2148AC466'
        'decoder_joint-model.int8.onnx' = 'A449F49ACD68979D418651DD2DCB737CC0F1BF0225E009E29EE326354EDBF7D3'
        'encoder-model.int8.onnx' = '3E0581FDA6AB843888B51E56D7EE78B6D5BC3237EC113AF1F732D1D5286AA155'
        'nemo128.onnx' = 'A9FDE1486EBFCC08F328D75AD4610C67835FEA58C73BA57E3209A6F6CF019E9F'
        'vocab.txt' = 'EC182B70DD42113AFF6C5372C75CAC58C952443EB22322F57BBD7F53977D497D'
    }
    foreach ($name in $model.Keys) {
        $source = Join-Path $ModelDir $name
        if ((Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ne $model[$name]) {
            throw "Unexpected Parakeet v2 file: $name"
        }
        $files["models\onnx-parakeet-v2\$name"] = $source
    }
}
foreach ($source in $files.Values) {
    if (!(Test-Path -LiteralPath $source -PathType Leaf)) { throw "Missing input: $source" }
}

$stage = (New-Item -ItemType Directory -Path $Destination).FullName
New-Item -ItemType Directory -Path (Join-Path $stage 'licenses\onnxruntime') | Out-Null
if ($ModelDir) { New-Item -ItemType Directory -Path (Join-Path $stage 'models\onnx-parakeet-v2') | Out-Null }
foreach ($name in $files.Keys) {
    Copy-Item -LiteralPath $files[$name] -Destination (Join-Path $stage $name)
}
$notices = @('ONNX Runtime 1.28.0 (Windows x64 CPU)',
    'See licenses/onnxruntime/LICENSE, ThirdPartyNotices.txt and Privacy.md in that folder.')
if ($VcRuntimeDir) {
    $notices += @('Microsoft Visual C++ Runtime files (msvcp140*.dll, vcruntime140*.dll), Microsoft Corporation,',
        'under the Microsoft Visual C++ Redistributable terms: https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files')
}
if ($ModelDir) {
    $notices += @('Speech model: Parakeet TDT 0.6B v2 by NVIDIA, licensed CC BY 4.0',
        '(https://creativecommons.org/licenses/by/4.0/). Source: https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2',
        'ONNX int8 conversion by istupakov: https://huggingface.co/istupakov/parakeet-tdt-0.6b-v2-onnx')
} else {
    $notices += 'Speech models are separate and are not included in this folder.'
}
$notices | Set-Content -LiteralPath (Join-Path $stage 'THIRD-PARTY-NOTICES.md') -Encoding ASCII
$checksums = foreach ($name in @($files.Keys) + 'THIRD-PARTY-NOTICES.md') {
    $hash = (Get-FileHash -LiteralPath (Join-Path $stage $name) -Algorithm SHA256).Hash
    "$hash  $($name.Replace('\','/'))"
}
$checksums | Set-Content -LiteralPath (Join-Path $stage 'SHA256SUMS.txt') -Encoding ASCII
Write-Output $stage
