# Builds the call helper, and a small package that gives it a name Windows knows.
# The certificate is made here and its key is gone when this ends: nobody can sign anything else with it, us included.
$ErrorActionPreference = 'Stop'
$here = Split-Path $MyInvocation.MyCommand.Path; $root = Split-Path $here
$out = "$here\parts"; $pkg = "$out\tmp\package"
New-Item -ItemType Directory -Force "$out\calls", $pkg | Out-Null
Push-Location $root; cargo build --release -p yeet-calls; if ($LASTEXITCODE) { exit 1 }; Pop-Location
Copy-Item "$root\target\release\YeetCalls.exe" $out -Force
$v = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "([\d.]+)"').Matches[0].Groups[1].Value
Copy-Item "$root\handsfree\package\*" $pkg -Recurse -Force
$build = if ($env:GITHUB_RUN_NUMBER) { $env:GITHUB_RUN_NUMBER } else { 0 }
(Get-Content "$pkg\AppxManifest.xml" -Raw).Replace('Version="0.0.0.0"', "Version=`"$v.$build`"") | Set-Content "$pkg\AppxManifest.xml" -Encoding utf8
$kit = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" | Sort-Object FullName | Select-Object -Last 1
$c = New-SelfSignedCertificate -Type Custom -Subject 'CN=Yeet calls' -FriendlyName 'Yeet calls' -KeyUsage DigitalSignature -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(10) `
  -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
try {
  & $kit.FullName pack /o /nv /d $pkg /p "$out\calls\YeetCalls.msix"; if ($LASTEXITCODE) { throw 'makeappx' }
  & "$($kit.DirectoryName)\signtool.exe" sign /fd SHA256 /sha1 $c.Thumbprint "$out\calls\YeetCalls.msix"; if ($LASTEXITCODE) { throw 'signtool' }
  Export-Certificate -Cert $c -FilePath "$out\calls\YeetCalls.cer" | Out-Null
} finally { Remove-Item "Cert:\CurrentUser\My\$($c.Thumbprint)" -DeleteKey }
