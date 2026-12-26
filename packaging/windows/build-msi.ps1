# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^\d{1,3}\.\d{1,3}\.\d{1,5}$')]
    [string] $Version,

    [Parameter(Mandatory)]
    [string] $BinaryDirectory,

    [Parameter(Mandatory)]
    [string] $OutputDirectory
)

# Builds the single per-machine Ferrosky MSI. The setup type (Desktop, Desktop + background
# service, Headless service only) is chosen at install time, not at build time.
$ErrorActionPreference = 'Stop'
$ProductVersion = [version] $Version
if ($ProductVersion.Major -gt 255 -or $ProductVersion.Minor -gt 255 -or $ProductVersion.Build -gt 65535) {
    throw 'MSI version components must not exceed 255.255.65535.'
}

$Binaries = (Resolve-Path -LiteralPath $BinaryDirectory).ProviderPath
$Repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).ProviderPath
# Machine type and optional header of each program. The helper for 32-bit ASCOM drivers is x86.
$X64 = @{ Name = 'x64 PE32+'; Machine = 0x8664; Magic = 0x020b }
$X86 = @{ Name = 'x86 PE32'; Machine = 0x014c; Magic = 0x010b }
$Programs = [ordered] @{
    'ferrosky-gui.exe' = $X64
    'ferroskyd.exe' = $X64
    'ferrosky.exe' = $X64
    'ferrosky-devhost.exe' = $X86
}
foreach ($Name in $Programs.Keys) {
    $Expected = $Programs[$Name]
    $Binary = Join-Path $Binaries $Name
    $Reader = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($Binary))
    try {
        if ($Reader.BaseStream.Length -lt 64 -or $Reader.ReadUInt16() -ne 0x5a4d) {
            throw "Expected a PE executable: $Binary"
        }
        $Reader.BaseStream.Position = 60
        $Header = $Reader.ReadUInt32()
        if ($Header -gt $Reader.BaseStream.Length - 26) {
            throw "Invalid PE header offset: $Binary"
        }
        $Reader.BaseStream.Position = $Header
        if ($Reader.ReadUInt32() -ne 0x00004550 -or $Reader.ReadUInt16() -ne $Expected.Machine) {
            throw "Expected an $($Expected.Name) executable: $Binary"
        }
        $Reader.BaseStream.Position = $Header + 22
        $Characteristics = $Reader.ReadUInt16()
        if (($Characteristics -band 0x2002) -ne 0x0002 -or $Reader.ReadUInt16() -ne $Expected.Magic) {
            throw "Expected an $($Expected.Name) application: $Binary"
        }
    } finally {
        $Reader.Dispose()
    }
}

if (-not (Test-Path -LiteralPath (Join-Path $Repo 'web\dist\index.html'))) {
    throw 'Build the web interface first: npm ci and npm run build in web.'
}

if (-not (Test-Path -LiteralPath (Join-Path $Repo 'target\licences\THIRD_PARTY_LICENSES.txt'))) {
    throw 'Write the licence notices first: cargo xtask licences.'
}

$Wix = (Get-Command wix -CommandType Application).Source
$Output = [System.IO.Directory]::CreateDirectory(
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
).FullName
$Package = Join-Path $Output "Ferrosky-$Version-x64.msi"
$Arguments = @(
    'build', '-arch', 'x64',
    '-d', "Version=$Version", '-d', "BinaryDir=$Binaries", '-d', "RepoDir=$Repo",
    '-ext', 'WixToolset.Firewall.wixext', '-ext', 'WixToolset.UI.wixext',
    '-o', $Package, (Join-Path $PSScriptRoot 'Ferrosky.wxs')
)
& $Wix @Arguments
if ($LASTEXITCODE -ne 0) {
    throw "WiX build failed ($LASTEXITCODE)."
}
Write-Output "Wrote $Package"
