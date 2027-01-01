# SPDX-License-Identifier: GPL-3.0-or-later
# launch-smoke.ps1 -Exe <opensidian.exe> -OutDir <dir> [-TimeoutSec 120] (windows.yml, #732)
#
# Starts the app on a fresh vault and reads its window through UI Automation, the interface screen
# readers use, so the app runs exactly as a user runs it (it refuses a DevTools port, 06-W6-7).
# A process that stays up proves nothing: Windows 1.0 stayed up on a blank "asset not found:
# index.html" page. PASS needs both, in the window of THIS process:
#   - index.html is the page: its New note button (DOM id newbtn = the UIA AutomationId);
#   - its scripts ran and reached the backend: the note of the vault is listed (its random name).
# Writes smoke.log and smoke.png (the window on the screen).
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$OutDir, [int]$TimeoutSec = 120)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
$null = New-Item -ItemType Directory -Force $OutDir
$log = Join-Path $OutDir 'smoke.log'
function Say([string]$m) { $l = "[$((Get-Date).ToUniversalTime().ToString('HH:mm:ss'))] $m"; Write-Host $l; Add-Content $log $l }

$note = "smoke-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
$vault = Join-Path $OutDir 'vault'
$null = New-Item -ItemType Directory -Force $vault
Set-Content (Join-Path $vault "$note.md") '# launch smoke'
$env:VAULT_DIR = $vault
Say "start $Exe (sha256 $((Get-FileHash $Exe -Algorithm SHA256).Hash.ToLower())), note $note"
$p = Start-Process -FilePath $Exe -PassThru -RedirectStandardError (Join-Path $OutDir 'app.err')
$ok = $false; $why = 'no window'; $last = ''; $win = $null
$end = (Get-Date).AddSeconds($TimeoutSec)
try {
  while ((Get-Date) -lt $end) {
    Start-Sleep 1
    $p.Refresh()
    if ($p.HasExited) { $why = "the app exited (code $($p.ExitCode))"; break }
    if ($p.MainWindowHandle -eq [IntPtr]::Zero) { continue }
    try {
      $win = [Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
      $all = $win.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
      $names = [Collections.Generic.List[string]]::new(); $ids = [Collections.Generic.List[string]]::new()
      foreach ($e in $all) { $c = $e.Current; if ($c.Name) { $names.Add($c.Name) }; if ($c.AutomationId) { $ids.Add($c.AutomationId) } }
    } catch { continue } # the tree changed under the walk: read it again
    $index = $ids.Contains('newbtn')
    $listed = @($names | Where-Object { $_.Contains($note) }).Count -gt 0
    $s = "window '$($win.Current.Name)': $($all.Count) elements, index.html=$index, note listed=$listed"
    if ($s -ne $last) { $last = $s; Say $s }
    $err = $names | Where-Object { $_ -match 'asset not found' } | Select-Object -First 1
    if ($err) { $why = "the window shows '$err'"; break }
    if ($index -and $listed) { $ok = $true; break }
    $why = "the UI did not come up within $TimeoutSec s (index.html=$index, note listed=$listed); names: $(($names | Select-Object -First 20) -join ' | ')"
  }
  if ($win) {
    try {
      $r = $win.Current.BoundingRectangle
      $bmp = [Drawing.Bitmap]::new([int]$r.Width, [int]$r.Height)
      $g = [Drawing.Graphics]::FromImage($bmp)
      $g.CopyFromScreen([int]$r.X, [int]$r.Y, 0, 0, $bmp.Size)
      $bmp.Save((Join-Path $OutDir 'smoke.png'), [Drawing.Imaging.ImageFormat]::Png)
      $g.Dispose(); $bmp.Dispose()
    } catch { Say "no screenshot: $_" }
  }
} finally {
  if (-not $p.HasExited) { & taskkill.exe /PID $p.Id /T /F | Out-Null; $null = $p.WaitForExit(15000) }
  $e = Join-Path $OutDir 'app.err'
  if (Test-Path $e) { Get-Content $e -TotalCount 40 | ForEach-Object { Say "stderr: $_" } }
}
if ($ok) { Say 'RESULT: PASS index.html loaded, its scripts ran, the vault is listed'; exit 0 }
Say "RESULT: FAIL $why"
Write-Host "::error::launch smoke: $why"
exit 1
