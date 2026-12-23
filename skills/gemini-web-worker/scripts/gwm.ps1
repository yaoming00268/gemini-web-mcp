param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CmdArgs
)

$binFile = Join-Path $PSScriptRoot "..\bin-path.txt"
$candidates = @()
if (Test-Path $binFile) {
    $recorded = (Get-Content -Raw $binFile).Trim()
    if ($recorded) { $candidates += $recorded }
}
$candidates += @(
    (Join-Path $PSScriptRoot "..\..\..\target\release\gemini-web-mcp.exe"),
    (Join-Path $PSScriptRoot "..\..\..\target\debug\gemini-web-mcp.exe"),
    "gemini-web-mcp.exe"
)

$bin = $null
foreach ($c in $candidates) {
    if ($c -eq "gemini-web-mcp.exe") {
        $found = Get-Command $c -ErrorAction SilentlyContinue
        if ($found) { $bin = $found.Source; break }
    } elseif (Test-Path $c) {
        $bin = (Resolve-Path $c).Path
        break
    }
}

if (-not $bin) {
    Write-Error "gemini-web-mcp.exe not found. Run 'cargo build --release' in the project root first."
    exit 1
}

& $bin cli @CmdArgs
exit $LASTEXITCODE
