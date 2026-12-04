# Switches Authenticode signing on for a Windows release row, when the
# repository holds the secrets for it (ADR 0176).
#
#     pwsh ci/setup-windows-signing.ps1
#
# Two providers, picked by which secrets are set — the owner buys one:
#
#   azure   Azure Artifact Signing (formerly Trusted Signing).
#           AZURE_TENANT_ID, AZURE_CLIENT_ID, AZURE_CLIENT_SECRET,
#           AZURE_SIGNING_ENDPOINT, AZURE_SIGNING_ACCOUNT, AZURE_SIGNING_PROFILE
#   sslcom  An SSL.com code signing certificate in eSigner (cloud signing).
#           ES_USERNAME, ES_PASSWORD, ES_TOTP_SECRET, and ES_CREDENTIAL_ID when
#           the account holds more than one certificate
#
# With neither, this says so and changes nothing: the build goes on unsigned,
# exactly as before. With one, it fetches the signing tool, merges a
# `bundle.windows.signCommand` into the release-only Tauri config that
# ci/render-legal.mjs wrote (apps/desktop/src-tauri/legal/tauri.legal.json),
# and leaves LUMEPEER_WINDOWS_SIGNING in GITHUB_ENV for the later steps. Tauri
# then calls ci/sign-windows.ps1 for the app, every sidecar, the uninstaller,
# the NSIS installer and the MSI.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
$scratch = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$config = Join-Path $root 'apps/desktop/src-tauri/legal/tauri.legal.json'

function Test-Set([string[]] $names) {
  foreach ($name in $names) {
    if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($name))) { return $false }
  }
  return $true
}

function Set-JobEnv([string] $name, [string] $value) {
  [Environment]::SetEnvironmentVariable($name, $value)
  if ($env:GITHUB_ENV) { Add-Content -Path $env:GITHUB_ENV -Value "$name=$value" -Encoding utf8 }
}

$azure = Test-Set @('AZURE_TENANT_ID', 'AZURE_CLIENT_ID', 'AZURE_CLIENT_SECRET', 'AZURE_SIGNING_ENDPOINT', 'AZURE_SIGNING_ACCOUNT', 'AZURE_SIGNING_PROFILE')
$sslcom = Test-Set @('ES_USERNAME', 'ES_PASSWORD', 'ES_TOTP_SECRET')

if (-not $azure -and -not $sslcom) {
  Write-Host '::notice::No Windows code signing secrets are set; this row builds unsigned installers (docs/release-readiness/OWNER-TODO.md).'
  exit 0
}
if (-not (Test-Path $config)) { throw "$config is missing: run ci/render-legal.mjs first" }

if ($azure) {
  # Microsoft's own route: signtool with the Artifact Signing dlib, which signs
  # through the account with the service principal in AZURE_* (it reads them
  # through DefaultAzureCredential). The dlib is x64/x86 only, so the x64
  # signtool is used on the Arm row too, under emulation.
  $kits = 'C:\Program Files (x86)\Windows Kits\10\bin'
  $signtool = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.Directory.Name -eq 'x64' } |
    Sort-Object { [version]($_.Directory.Parent.Name -replace '[^0-9.]', '') } -Descending |
    Select-Object -First 1
  if (-not $signtool) { throw "no x64 signtool.exe under $kits" }

  $version = '1.0.128'
  $package = Join-Path $scratch "artifactsigning-$version"
  if (-not (Test-Path $package)) {
    $nupkg = Join-Path $scratch "artifactsigning-$version.zip"
    Invoke-WebRequest -Uri "https://www.nuget.org/api/v2/package/Microsoft.ArtifactSigning.Client/$version" -OutFile $nupkg
    Expand-Archive -Path $nupkg -DestinationPath $package
  }
  $dlib = Get-ChildItem -Path $package -Filter Azure.CodeSigning.Dlib.dll -Recurse |
    Where-Object { $_.FullName -match '[\\/]x64[\\/]' } | Select-Object -First 1
  if (-not $dlib) { throw "Microsoft.ArtifactSigning.Client $version holds no x64 Azure.CodeSigning.Dlib.dll" }

  $metadata = Join-Path $scratch 'artifactsigning-metadata.json'
  @{
    Endpoint               = $env:AZURE_SIGNING_ENDPOINT
    CodeSigningAccountName = $env:AZURE_SIGNING_ACCOUNT
    CertificateProfileName = $env:AZURE_SIGNING_PROFILE
  } | ConvertTo-Json | ForEach-Object { [IO.File]::WriteAllText($metadata, $_) }

  Set-JobEnv 'LUMEPEER_WINDOWS_SIGNING' 'azure'
  Set-JobEnv 'LUMEPEER_SIGNTOOL' $signtool.FullName
  Set-JobEnv 'LUMEPEER_AZURE_DLIB' $dlib.FullName
  Set-JobEnv 'LUMEPEER_AZURE_METADATA' $metadata
  Write-Host "Authenticode via Azure Artifact Signing ($($env:AZURE_SIGNING_ACCOUNT)/$($env:AZURE_SIGNING_PROFILE)), signtool $($signtool.FullName)"
} else {
  # SSL.com's CodeSignTool, the release its own GitHub action pins. The
  # Windows zip carries its Java runtime.
  $version = 'v1.3.0'
  $tool = Join-Path $scratch "CodeSignTool-$version"
  if (-not (Test-Path $tool)) {
    $zip = Join-Path $scratch "CodeSignTool-$version.zip"
    Invoke-WebRequest -Uri "https://github.com/SSLcom/CodeSignTool/releases/download/$version/CodeSignTool-$version-windows.zip" -OutFile $zip
    Expand-Archive -Path $zip -DestinationPath $tool
  }
  $bat = Get-ChildItem -Path $tool -Filter CodeSignTool.bat -Recurse | Select-Object -First 1
  if (-not $bat) { throw "CodeSignTool $version holds no CodeSignTool.bat" }
  Set-JobEnv 'LUMEPEER_WINDOWS_SIGNING' 'sslcom'
  Set-JobEnv 'LUMEPEER_CODESIGNTOOL' $bat.FullName
  Write-Host "Authenticode via SSL.com eSigner, CodeSignTool $version"
}

# Any signtool on the runner can check the result, whichever provider signed.
if (-not $env:LUMEPEER_SIGNTOOL) {
  $any = Get-ChildItem -Path 'C:\Program Files (x86)\Windows Kits\10\bin' -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.Directory.Name -eq 'x64' } | Select-Object -First 1
  if ($any) { Set-JobEnv 'LUMEPEER_SIGNTOOL' $any.FullName }
}

$sign = (Join-Path $PSScriptRoot 'sign-windows.ps1')
$json = Get-Content -Raw -Path $config | ConvertFrom-Json
$windows = [pscustomobject]@{ signCommand = [pscustomobject]@{ cmd = 'pwsh'; args = @('-NoProfile', '-File', $sign, '%1') } }
$json.bundle | Add-Member -NotePropertyName windows -NotePropertyValue $windows -Force
# No BOM: Tauri's config parser takes the file as plain JSON.
[IO.File]::WriteAllText($config, ($json | ConvertTo-Json -Depth 8))
Write-Host "signCommand merged into $config"
