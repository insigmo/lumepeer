# Signs one file with Authenticode (ADR 0176). Tauri calls it, through the
# `bundle.windows.signCommand` ci/setup-windows-signing.ps1 configured, for
# every binary and installer it produces:
#
#     pwsh ci/sign-windows.ps1 <file>
#     pwsh ci/sign-windows.ps1 -Verify <file> [<file> ...]
#
# The provider and the tool paths come from the environment that setup script
# left behind; the credentials come from the repository secrets. Nothing here
# prints a secret.
param(
  [switch] $Verify,
  [Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)] [string[]] $Path
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked([string] $exe, [string[]] $arguments) {
  & $exe @arguments
  if ($LASTEXITCODE -ne 0) { throw "$(Split-Path -Leaf $exe) exited with $LASTEXITCODE" }
}

if ($Verify) {
  if (-not $env:LUMEPEER_SIGNTOOL) { throw 'LUMEPEER_SIGNTOOL is not set: no signtool to verify with' }
  foreach ($file in $Path) {
    # /pa: the default Authenticode policy, what Windows itself checks.
    Invoke-Checked $env:LUMEPEER_SIGNTOOL @('verify', '/pa', '/v', $file)
  }
  exit 0
}

foreach ($file in $Path) {
  $file = (Resolve-Path $file).Path
  switch ($env:LUMEPEER_WINDOWS_SIGNING) {
    'azure' {
      Invoke-Checked $env:LUMEPEER_SIGNTOOL @(
        'sign', '/v', '/fd', 'SHA256',
        '/tr', 'http://timestamp.acs.microsoft.com', '/td', 'SHA256',
        '/dlib', $env:LUMEPEER_AZURE_DLIB, '/dmdf', $env:LUMEPEER_AZURE_METADATA,
        $file)
    }
    'sslcom' {
      # CodeSignTool writes the signed copy into an output directory (it asks
      # before overwriting in place, and nobody is there to answer), so sign
      # into a fresh one and move the result over the original.
      $out = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('n'))
      New-Item -ItemType Directory -Path $out | Out-Null
      $arguments = @('sign', "-username=$($env:ES_USERNAME)", "-password=$($env:ES_PASSWORD)", "-totp_secret=$($env:ES_TOTP_SECRET)", "-input_file_path=$file", "-output_dir_path=$out")
      if ($env:ES_CREDENTIAL_ID) { $arguments += "-credential_id=$($env:ES_CREDENTIAL_ID)" }
      Push-Location (Split-Path -Parent $env:LUMEPEER_CODESIGNTOOL)
      try {
        $log = & $env:LUMEPEER_CODESIGNTOOL @arguments 2>&1 | Out-String
      } finally {
        Pop-Location
      }
      $signed = Join-Path $out (Split-Path -Leaf $file)
      # CodeSignTool can exit 0 after an error, so the signed file is the proof.
      if (-not (Test-Path $signed)) {
        throw "CodeSignTool produced no signed $(Split-Path -Leaf $file): $($log -replace [regex]::Escape([string]$env:ES_PASSWORD), '***')"
      }
      Move-Item -Path $signed -Destination $file -Force
      Remove-Item -Recurse -Force $out
      Write-Host "signed $file"
    }
    default {
      throw "LUMEPEER_WINDOWS_SIGNING is '$($env:LUMEPEER_WINDOWS_SIGNING)': run ci/setup-windows-signing.ps1 first"
    }
  }
}
