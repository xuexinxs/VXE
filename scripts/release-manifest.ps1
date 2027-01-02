# Generate release/latest.json and release/SHA256SUMS.txt from release/VXE.exe.
#
# Every GitHub Release of VXE must upload three files together:
#   - VXE.exe
#   - latest.json        (read by the client first; /releases/latest/download/latest.json)
#   - SHA256SUMS.txt     (fallback checksum source for the GitHub API release path)
#
# `notes` is stored as the raw GitHub Release Markdown string so the client renders
# headings, paragraphs, nested lists, inline code and bold consistently.
# `-NotesPath` preserves blank lines and indentation; point it at the GitHub Release body
# Markdown file. After editing a published GitHub Release body, rerun this script and
# replace latest.json on that release.
#
# Usage:
#   powershell -File scripts/release-manifest.ps1 -Version v3.7.5 -NotesPath notes.md
#   powershell -File scripts/release-manifest.ps1 -Version v3.7.5 -Notes "新增 X 系列鼠标支持","修复休眠后电量为 0%"
param(
    [string]$Version = "",
    [string[]]$Notes = @(),
    [string]$NotesPath = "",
    [string]$ExePath = "",
    [string]$OutDir = "",
    [string]$PublishedAt = "",
    [string]$DownloadUrl = ""
)

function Test-MarkdownBlockLine {
    param([string]$Line)
    $trimmed = $Line.Trim()
    if ($trimmed -eq "") { return $false }
    if ($trimmed -match '^#{1,6}\s') { return $true }
    if ($trimmed -match '^[-*+]\s') { return $true }
    if ($trimmed -match '^\d+[\.\)]\s') { return $true }
    if ($trimmed -match '^```|^~~~') { return $true }
    if ($trimmed -match '^<!--|^---+$|^\*\*\*+$|^___+$') { return $true }
    return $false
}

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $ExePath) { $ExePath = Join-Path $root "release\VXE.exe" }
if (-not $OutDir) { $OutDir = Join-Path $root "release" }
if (-not $Version) {
    $Version = (& git -C $root describe --tags --abbrev=0 2>$null | Select-Object -First 1)
    if (-not $Version) { throw "version is required: pass -Version vX.Y.Z" }
    $Version = $Version.Trim()
}
if (-not $Version.StartsWith("v")) { $Version = "v$Version" }
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "VXE.exe not found: $ExePath (build Release and copy it to release/VXE.exe first)"
}
$exe = Get-Item -LiteralPath $ExePath
$sha256 = (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash.ToLowerInvariant()
$size = [int64]$exe.Length
if (-not $DownloadUrl) {
    $DownloadUrl = "https://github.com/xuexinxs/VXE/releases/download/$Version/VXE.exe"
}
$notesMarkdown = ""
if ($NotesPath) {
    $resolvedNotes = (Resolve-Path -LiteralPath $NotesPath).Path
    $notesMarkdown = [System.IO.File]::ReadAllText($resolvedNotes, [System.Text.Encoding]::UTF8)
    $notesMarkdown = $notesMarkdown.Replace("`r`n", "`n").Replace("`r", "`n").TrimEnd([char[]]"`n")
} elseif ($Notes.Count -gt 0) {
    $noteLines = @()
    foreach ($note in $Notes) {
        $raw = ([string]$note).TrimEnd()
        if ($raw.Trim() -eq "") { continue }
        if ($raw -match "[\r\n]") {
            foreach ($line in ($raw -split "\r?\n")) {
                $noteLines += $line.TrimEnd()
            }
        } elseif (Test-MarkdownBlockLine $raw) {
            $noteLines += $raw
        } else {
            $noteLines += "- " + $raw.Trim()
        }
    }
    $notesMarkdown = $noteLines -join "`n"
}

$manifest = [ordered]@{
    version = $Version
    url     = $DownloadUrl
    size    = $size
    sha256  = $sha256
    notes   = $notesMarkdown
}
if ($PublishedAt) { $manifest.published_at = $PublishedAt }
$json = $manifest | ConvertTo-Json -Depth 4

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$jsonPath = Join-Path $OutDir "latest.json"
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
[System.IO.File]::WriteAllText($jsonPath, $json + "`n", $utf8NoBom)
[System.IO.File]::WriteAllText($sumsPath, "$sha256  VXE.exe`n", $utf8NoBom)

Write-Host "version : $Version"
Write-Host "size    : $size bytes"
Write-Host "sha256  : $sha256"
Write-Host "url     : $DownloadUrl"
Write-Host "wrote   : $jsonPath"
Write-Host "wrote   : $sumsPath"
Write-Host "Upload VXE.exe, latest.json and SHA256SUMS.txt to the same GitHub Release."
