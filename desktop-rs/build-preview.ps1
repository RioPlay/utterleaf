# Build an unsigned Windows x64 preview using Cargo and LLVM resource tools.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RuntimeDir
)

$ErrorActionPreference = 'Stop'
$runtime = (Resolve-Path -LiteralPath $RuntimeDir).Path
$output = Join-Path $PSScriptRoot 'target\preview'
New-Item -ItemType Directory -Path $output -Force | Out-Null
$folder = Join-Path $output 'Utterleaf'
$archive = Join-Path $output 'Utterleaf-rust-windows-x64.zip'
if ((Test-Path -LiteralPath $folder) -or (Test-Path -LiteralPath $archive)) {
    throw 'A previous preview already exists in target\preview.'
}

Push-Location $PSScriptRoot
try {
    $res = Join-Path $output 'utterleaf.res'
    llvm-rc /fo $res artwork/utterleaf.rc
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile the Windows icon resource.' }
    $resource = $res
    $rustHost = rustc --print host-tuple
    if ($LASTEXITCODE -ne 0) { throw 'Could not identify the Rust host toolchain.' }
    if ($rustHost -ne 'x86_64-pc-windows-msvc') {
        $resource = Join-Path $output 'utterleaf-icon.obj'
        llvm-cvtres /machine:X64 "/out:$resource" $res
        if ($LASTEXITCODE -ne 0) { throw 'Could not convert the Windows icon resource.' }
    }

    cargo build --release --locked --target-dir $output --bin utterleaf-rs-cli
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile the CLI.' }
    cargo rustc --release --locked --target-dir $output --bin utterleaf-rs -- -C "link-arg=$resource"
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile the tray application.' }

    $staged = .\stage-portable.ps1 -RuntimeDir $runtime -Destination $folder -BuildDir (Join-Path $output 'release') -VcRuntimeDir (Join-Path $env:SystemRoot 'System32')
    $doctor = & (Join-Path $staged 'utterleaf-rs-cli.exe') --doctor
    $doctor | Write-Host
    if ($LASTEXITCODE -ne 0 -or !($doctor -match '^\s*onnxruntime\s*:\s*found')) {
        throw 'The staged CLI did not locate ONNX Runtime.'
    }

    Compress-Archive -LiteralPath $staged -DestinationPath $archive
    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $([IO.Path]::GetFileName($archive))" | Set-Content -Encoding ASCII (Join-Path $output 'ARCHIVE-SHA256.txt')
    Write-Output $archive
} finally {
    Pop-Location
}
