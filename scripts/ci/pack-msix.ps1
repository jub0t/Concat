# Packs Concat's Windows program as an .msix for the Microsoft Store.
#
#   scripts/ci/pack-msix.ps1 -Program <folder with concat.exe> -Version 0.2.15 -Out Concat.msix
#
# The identity comes from the environment, as Partner Center reserved it:
#   MSSTORE_IDENTITY_NAME           Package/Identity/Name
#   MSSTORE_PUBLISHER               Package/Identity/Publisher, CN=...
#   MSSTORE_PUBLISHER_DISPLAY_NAME  Package/Properties/PublisherDisplayName
#   MSSTORE_DISPLAY_NAME            the reserved name; Concat when empty
#
# The package is not signed: the Store signs it.
#Requires -Version 7
param(
  [Parameter(Mandatory = $true)][string]$Program,
  [Parameter(Mandatory = $true)][string]$Version,
  [Parameter(Mandatory = $true)][string]$Out
)
$ErrorActionPreference = "Stop"

foreach ($name in "MSSTORE_IDENTITY_NAME", "MSSTORE_PUBLISHER", "MSSTORE_PUBLISHER_DISPLAY_NAME") {
  if (-not [Environment]::GetEnvironmentVariable($name)) { throw "$name is not set" }
}
if (-not (Test-Path "$Program\concat.exe")) { throw "$Program\concat.exe is not there" }

# The Store takes no version whose first number is 0, keeps the fourth for
# itself, and only ever moves up. So its first number is Concat's and one
# more: 0.2.15 is 1.2.15.0 there, and 1.0.0 will be 2.0.0.0.
if ($Version -notmatch "^(\d+)\.(\d+)\.(\d+)$") { throw "'$Version' is not a release's version" }
$storeVersion = "$([int]$Matches[1] + 1).$($Matches[2]).$($Matches[3]).0"

function Find-Tool($name) {
  $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\$name" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
  if (-not $tool) { throw "$name is not in the Windows SDK" }
  $tool.FullName
}

$assets = Join-Path $PSScriptRoot "..\..\assets\windows"
$temp = [IO.Path]::GetTempPath()
$pack = Join-Path $temp "concat-msix"
if (Test-Path $pack) { Remove-Item -Recurse -Force $pack }
New-Item -ItemType Directory $pack | Out-Null
Copy-Item -Recurse "$assets\store" "$pack\Assets"

$display = $env:MSSTORE_DISPLAY_NAME ? $env:MSSTORE_DISPLAY_NAME : "Concat"
$fill = [ordered]@{
  "{IdentityName}" = $env:MSSTORE_IDENTITY_NAME
  "{Publisher}" = $env:MSSTORE_PUBLISHER
  "{PublisherDisplayName}" = $env:MSSTORE_PUBLISHER_DISPLAY_NAME
  "{DisplayName}" = $display
  "{Version}" = $storeVersion
  "{Arch}" = "x64"
}
$manifest = Get-Content -Raw "$assets\AppxManifest.xml"
foreach ($word in $fill.Keys) {
  $manifest = $manifest.Replace($word, [Security.SecurityElement]::Escape($fill[$word]))
}
# UTF-8 with no BOM.
[IO.File]::WriteAllText("$pack\AppxManifest.xml", $manifest, [Text.UTF8Encoding]::new($false))

# The logos' index, made before the program is copied in, so that it holds
# the logos and not every DLL.
& (Find-Tool "makepri.exe") new /o /pr $pack /cf (Resolve-Path "$assets\priconfig.xml").Path `
  /mn "$pack\AppxManifest.xml" /of "$pack\resources.pri"
if ($LASTEXITCODE -ne 0) { throw "makepri failed with $LASTEXITCODE" }

Copy-Item -Recurse "$Program\*" $pack
& (Find-Tool "makeappx.exe") pack /o /d $pack /p $Out
if ($LASTEXITCODE -ne 0) { throw "makeappx failed with $LASTEXITCODE" }
Remove-Item -Recurse -Force $pack
Write-Host "$Out is $display $storeVersion"
