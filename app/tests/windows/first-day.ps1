<#
.SYNOPSIS
  The first day of a user on Windows, in the running app: onboarding, connecting Claude Code and Codex, a turn that starts, waits and
  ends, the tray, the shortcut, the ambient scene, the start with the login, an update, and "Delete everything".

.DESCRIPTION
  Starts the real app with an invented home folder (a space in its name) and invented agent logs, finds the buttons the way
  a screen reader does (UI Automation) and clicks them with the real mouse. The hooks are run from what Connect wrote, the
  way Claude Code (a program and its arguments) and Codex (a line for PowerShell) run them.

  Needs an interactive desktop (a GitHub windows-latest runner, or a Windows PC nobody uses meanwhile), Windows PowerShell
  5.1, and an app with the real collector: a release build, or a debug build with `--features collector`.
  It adds and removes the login entry of the current user (Run, "Busyholm") and the name of the app's notices (HKCU
  Software\Classes\AppUserModelId), and nothing else outside <OutDir>.

.EXAMPLE
  powershell -File app\tests\windows\first-day.ps1 -Binary app\src-tauri\target\release\busyholm.exe
#>
param([Parameter(Mandatory = $true)][string]$Binary, [string]$OutDir = '', [switch]$Pictures)
$ErrorActionPreference = 'Stop'
$Binary = (Resolve-Path -LiteralPath $Binary).Path
if (-not $OutDir) { $OutDir = Join-Path $env:TEMP ('busyholm-first-day-' + (Get-Date -Format 'yyyyMMdd-HHmmss')) }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class BhDay {
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public MOUSEINPUT mi; }
  [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] a, int size);
  [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr r);
  public static void Dpi() { SetProcessDpiAwarenessContext(new IntPtr(-4)); }
  public static void Move(int x, int y) { SetCursorPos(x, y); }
  static void Mouse(uint flags) { INPUT[] a = new INPUT[1]; a[0].mi.flags = flags; SendInput(1, a, Marshal.SizeOf(typeof(INPUT))); }
  public static void Click(int x, int y, bool right) {
    SetCursorPos(x - 3, y); System.Threading.Thread.Sleep(60); SetCursorPos(x, y); System.Threading.Thread.Sleep(120);
    Mouse(right ? 0x8u : 0x2u); System.Threading.Thread.Sleep(50); Mouse(right ? 0x10u : 0x4u);
  }
  public static void Keys(params byte[] vk) {
    foreach (byte k in vk) keybd_event(k, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(50);
    for (int i = vk.Length - 1; i >= 0; i--) keybd_event(vk[i], 0, 2, UIntPtr.Zero);
  }
  delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Each f, IntPtr l);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, System.Text.StringBuilder s, int n);
  // The window of a process that is on the screen, by its title or by its class. (The tree of UI Automation leaves out
  // menus and windows without a place in the taskbar.)
  public static IntPtr Find(uint process, string title, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumWindows(delegate(IntPtr h, IntPtr l) {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid != process || !IsWindowVisible(h)) return true;
      System.Text.StringBuilder t = new System.Text.StringBuilder(200), c = new System.Text.StringBuilder(200);
      GetWindowTextW(h, t, 200); GetClassNameW(h, c, 200);
      if ((title != null && t.ToString() != title) || (cls != null && c.ToString() != cls)) return true;
      found = h; return false;
    }, IntPtr.Zero);
    return found;
  }
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int l, t, r, b; }
  [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr m);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetMenuStringW(IntPtr m, uint i, System.Text.StringBuilder s, int n, uint f);
  [DllImport("user32.dll")] static extern bool GetMenuItemRect(IntPtr w, IntPtr m, uint i, out RECT r);
  // The place of an item in the open menu of a process, or null.
  public static int[] MenuItem(uint process, string text) {
    IntPtr w = Find(process, null, "#32768"), m;
    if (w == IntPtr.Zero || SendMessageTimeout(w, 0x1E1, IntPtr.Zero, IntPtr.Zero, 2, 2000, out m) == IntPtr.Zero) return null;   // MN_GETHMENU
    for (uint i = 0; i < GetMenuItemCount(m); i++) {
      System.Text.StringBuilder s = new System.Text.StringBuilder(200); GetMenuStringW(m, i, s, 200, 0x400);
      RECT r;
      if (s.ToString().Replace("&", "") == text && GetMenuItemRect(IntPtr.Zero, m, i, out r)) return new int[] { r.l, r.t, r.r, r.b };
    }
    return null;
  }
  [StructLayout(LayoutKind.Sequential)] struct POINT { public int x, y; }
  [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int size; public RECT all, work; public uint flags; }
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint f);
  [DllImport("user32.dll")] static extern bool GetMonitorInfoW(IntPtr m, ref MONITORINFO i);
  // What a window paints, and its display.
  public static string Paints(IntPtr h) { RECT r; POINT p = new POINT(); GetClientRect(h, out r); ClientToScreen(h, ref p); return p.x + "," + p.y + "," + (p.x + r.r) + "," + (p.y + r.b); }
  public static string Display(IntPtr h) { MONITORINFO i = new MONITORINFO(); i.size = Marshal.SizeOf(typeof(MONITORINFO)); GetMonitorInfoW(MonitorFromWindow(h, 2), ref i); return i.all.l + "," + i.all.t + "," + i.all.r + "," + i.all.b; }
  // Does the thread of this window still take messages?
  public static bool Answers(IntPtr h) { IntPtr r; return SendMessageTimeout(h, 0, IntPtr.Zero, IntPtr.Zero, 2, 2000, out r) != IntPtr.Zero; }
}
'@
[BhDay]::Dpi()
$AE = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
$Kinds = [System.Windows.Automation.ControlType]

# ---- the invented computer ----------------------------------------------------------------------
$Home2 = Join-Path $OutDir 'home\Sam Reed'
$Roaming = Join-Path $Home2 'AppData\Roaming'
$Data = Join-Path $Roaming 'Busyholm'
$Claude = Join-Path $Home2 '.claude'
$Codex = Join-Path $Home2 '.codex'
$App = Join-Path $OutDir 'the app'   # the login entry is written without quotation marks
$Log = Join-Path $OutDir 'app.log'
foreach ($d in $Roaming, (Join-Path $Home2 'AppData\Local'), "$Claude\projects\p", $App) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
Copy-Item -LiteralPath $Binary (Join-Path $App 'busyholm.exe')
$shim = @((Join-Path (Split-Path $Binary) 'busyholm-hook.exe'), (Join-Path (Split-Path $Binary) '..\..\..\..\target\debug\busyholm-hook.exe')) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
Copy-Item -LiteralPath $shim (Join-Path $App 'busyholm-hook.exe')
$Exe = Join-Path $App 'busyholm.exe'
function Write-Text([string]$path, [string]$text) { [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding $false)) }
$OwnSettings = '{"model":"opus","statusLine":{"type":"command","command":"echo mine"}}'
Write-Text "$Claude\settings.json" $OwnSettings
$then = [DateTime]::UtcNow.AddDays(-5)
$day = Join-Path $Codex ('sessions\' + $then.ToString('yyyy\\MM\\dd')); New-Item -ItemType Directory -Force -Path $day | Out-Null
function At([int]$min) { return $then.AddMinutes($min).ToString("yyyy-MM-dd'T'HH:mm:ss.fff'Z'") }
$lines = foreach ($i in 1..3) {
  '{"type":"user","timestamp":"' + (At (10 * $i)) + '","sessionId":"old","uuid":"u' + $i + '","message":{"role":"user","content":"BHCANARY"}}'
  '{"type":"assistant","timestamp":"' + (At (10 * $i + 4)) + '","sessionId":"old","uuid":"a' + $i + '","message":{"id":"m' + $i + '","role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"BHCANARY"}]}}'
}
Write-Text "$Claude\projects\p\old.jsonl" (($lines -join "`n") + "`n")
$lines = @('{"timestamp":"' + (At 0) + '","type":"session_meta","payload":{"id":"old-codex","cwd":"C:\\BHCANARY"}}')
foreach ($i in 1..2) { foreach ($t in @('task_started', 0), @('task_complete', 3)) { $lines += '{"timestamp":"' + (At (10 * $i + $t[1])) + '","type":"event_msg","payload":{"type":"' + $t[0] + '","turn_id":"t' + $i + '"}}' } }
Write-Text (Join-Path $day ('rollout-' + $then.ToString('yyyy-MM-ddTHH-mm-ss') + '-old.jsonl')) (($lines -join "`n") + "`n")
[IO.File]::SetLastWriteTimeUtc((Get-ChildItem $day)[0].FullName, $then); [IO.File]::SetLastWriteTimeUtc("$Claude\projects\p\old.jsonl", $then)
$env:USERPROFILE = $Home2; $env:APPDATA = $Roaming; $env:HOME = $null; $env:CLAUDE_CONFIG_DIR = $null; $env:CODEX_HOME = $null
$env:BUSYHOLM_TEST_LOG = $Log
[Console]::InputEncoding = New-Object Text.UTF8Encoding $false   # else what goes into a hook begins with a byte order mark

# ---- helpers ------------------------------------------------------------------------------------
$Results = New-Object System.Collections.ArrayList
function Rec([string]$name, [bool]$ok, $detail = '') {
  [void]$Results.Add([ordered]@{ name = $name; ok = $ok; detail = $detail })
  Write-Host ('{0,-5} {1}{2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $(if ($detail -ne '') { ' :: ' + ($detail | ConvertTo-Json -Compress -Depth 4) } else { '' }))
}
function Wait-For([double]$seconds, [scriptblock]$what) {
  $end = (Get-Date).AddSeconds($seconds)
  while ($true) {
    $r = $null
    try { $r = & $what } catch [System.Windows.Automation.ElementNotAvailableException] { }
    if ($r) { return $r }
    if ((Get-Date) -ge $end) { return $null }
    Start-Sleep -Milliseconds 100
  }
}
$script:Seen = 0
function Read-Log {
  if (-not (Test-Path -LiteralPath $Log)) { return @() }
  $fs = [IO.File]::Open($Log, 'Open', 'Read', 'ReadWrite'); $sr = New-Object IO.StreamReader $fs
  try { $text = $sr.ReadToEnd() } finally { $sr.Dispose() }
  return @($text -split "`n" | Where-Object { $_.Trim() } | ForEach-Object { try { $_ | ConvertFrom-Json } catch { } })
}
# The lines from here on: what a step causes is looked for behind this mark only.
function Mark { $script:Seen = @(Read-Log).Count }
function Event([string]$name, [scriptblock]$that = { $true }, [double]$seconds = 10) {
  return Wait-For $seconds { @(Read-Log) | Select-Object -Skip $script:Seen | Where-Object { $_.event -eq $name -and (& $that $_.data) } | Select-Object -First 1 }
}
function Window([string]$title, [double]$seconds = 15) {
  return Wait-For $seconds { $h = [BhDay]::Find($script:Proc.Id, $title, [NullString]::Value); if ($h -ne [IntPtr]::Zero) { $AE::FromHandle($h) } }
}
function Find($window, [string]$name, $kind, [double]$seconds = 15) {
  $c = New-Object System.Windows.Automation.PropertyCondition $AE::IsEnabledProperty, $true
  return Wait-For $seconds { $window.FindAll($Scope::Descendants, $c) | Where-Object { $kind -contains $_.Current.ControlType -and $_.Current.Name -like $name -and $_.Current.BoundingRectangle.Width -gt 0 } | Select-Object -Last 1 }
}
function Text($window) {
  return (@($window.FindAll($Scope::Descendants, (New-Object System.Windows.Automation.PropertyCondition $AE::ControlTypeProperty, $Kinds::Text)) | ForEach-Object { $_.Current.Name }) -join ' ')
}
function Says($window, [string]$pattern, [double]$seconds = 15) { return [bool](Wait-For $seconds { (Text $window) -match $pattern }) }
function Press($window, [string]$name, $kind = $Kinds::Button) {
  $e = Find $window $name $kind
  if (-not $e) { Picture ('no ' + $name); throw "no '$name' in '$($window.Current.Name)'; it says: $(Text $window)" }
  try { $e.SetFocus() } catch { }   # scrolls it into view
  Start-Sleep -Milliseconds 250
  $r = $e.Current.BoundingRectangle
  [BhDay]::Click([int]($r.X + [Math]::Min($r.Width / 2, 60)), [int]($r.Y + $r.Height / 2), $false)
}
function Gone([string]$title, [double]$seconds = 8) { return [bool](Wait-For $seconds { -not (Window $title 0) }) }
function Picture([string]$name) {
  if (-not $Pictures) { return }
  $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
  $p = New-Object System.Drawing.Bitmap $b.Width, $b.Height; $g = [System.Drawing.Graphics]::FromImage($p)
  $g.CopyFromScreen($b.X, $b.Y, 0, 0, $p.Size); $p.Save((Join-Path $OutDir (($name -replace '[^\w]+', '-') + '.png'))); $g.Dispose(); $p.Dispose()
}
function Start-App([string]$file = $Exe, [string]$arguments = '') {
  Mark
  $script:Proc = if ($arguments) { Start-Process -FilePath $file -ArgumentList $arguments -PassThru } else { Start-Process -FilePath $file -PassThru }
  if (-not (Event 'strip_visibility' { param($d) $d.visible } 60)) { throw 'the strip never came' }
}
function Answers { return [BhDay]::Answers([IntPtr](Window 'Busyholm strip' 5).Current.NativeWindowHandle) }
function Json([string]$path) { return [IO.File]::ReadAllText($path) | ConvertFrom-Json }
function Run([string]$file, [string]$arguments, [string]$in) {
  $i = New-Object Diagnostics.ProcessStartInfo $file, $arguments
  $i.UseShellExecute = $false; $i.CreateNoWindow = $true; $i.RedirectStandardInput = $true; $i.RedirectStandardOutput = $true; $i.RedirectStandardError = $true
  $p = [Diagnostics.Process]::Start($i); $p.StandardInput.Write($in); $p.StandardInput.Close()
  $out = $p.StandardOutput.ReadToEnd() + $p.StandardError.ReadToEnd(); $p.WaitForExit()
  if ($p.ExitCode -ne 0 -or $out) { Rec "a hook is silent and ends well" $false "$($p.ExitCode) $out" }
}
function Claude-Hook([string]$event, $more = @{}) {
  $h = (Json "$Claude\settings.json").hooks.$event[0].hooks[0]
  $body = @{ hook_event_name = $event; session_id = 'day-claude'; cwd = 'C:\BHCANARY' } + $more | ConvertTo-Json -Compress
  Run $h.command ((@($h.args) | ForEach-Object { '"' + $_ + '"' }) -join ' ') $body
}
function Codex-Hook([string]$event, $more = @{}) {
  $line = (Json "$Codex\hooks.json").hooks.$event[0].hooks[0].command
  $body = @{ hook_event_name = $event; session_id = 'day-codex'; turn_id = 't1'; cwd = 'C:\BHCANARY' } + $more | ConvertTo-Json -Compress
  Run 'powershell.exe' ('-NoProfile -Command ' + '"' + $line.Replace('"', '\"') + '"') $body
}
# Windows 11 puts a new icon behind the arrow of the taskbar, where the user has to look for it as well.
function Tray([bool]$right) {
  $named = { param($in) if ($in) { $in.FindAll($Scope::Descendants, (New-Object System.Windows.Automation.PropertyCondition $AE::AutomationIdProperty, 'NotifyItemIcon')) | Where-Object { $_.Current.Name -like 'Busyholm*' -and $_.Current.BoundingRectangle.Width -gt 0 } | Select-Object -First 1 } }
  $class = { param($c) $AE::RootElement.FindFirst($Scope::Children, (New-Object System.Windows.Automation.PropertyCondition $AE::ClassNameProperty, $c)) }
  # Its place, once it stays there: the list behind the arrow opens and closes slowly.
  $place = {
    foreach ($c in 'Shell_TrayWnd', 'TopLevelWindowForOverflowXamlIsland') {
      $icon = & $named (& $class $c)
      if ($icon) { $a = $icon.Current.BoundingRectangle; Start-Sleep -Milliseconds 400; $b = $icon.Current.BoundingRectangle; if ($b.Width -gt 0 -and $a -eq $b) { return $b } }
    }
  }
  $r = Wait-For 1 $place
  if (-not $r) {
    $arrow = (@(Read-Log) | Where-Object { $_.event -eq 'tray_rect' -and $_.data.rect } | Select-Object -Last 1).data.rect   # Windows gives the place of the arrow for a hidden icon
    if (-not $arrow) { throw 'Windows gave the tray icon no place' }
    [BhDay]::Click([int]($arrow[0] + $arrow[2] / 2), [int]($arrow[1] + $arrow[3] / 2), $false)
    $r = Wait-For 6 $place
    if (-not $r) { Picture 'no tray icon'; throw 'no icon in the taskbar and none behind its arrow' }
  }
  [BhDay]::Click([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2), $right)
}
function Tray-Menu([string]$item) {
  Tray $true
  $r = Wait-For 5 { [BhDay]::MenuItem($script:Proc.Id, $item) }
  if (-not $r) { Picture ('no menu item ' + $item); throw "no '$item' in the tray menu" }
  Start-Sleep -Milliseconds 200; Picture ('menu ' + $item)
  [BhDay]::Click($r[0] + 40, [int](($r[1] + $r[3]) / 2), $false)
}
# The library behind the switch writes for the whole computer when the app runs as an administrator, as on a runner.
$RunKeys = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Run'
$NoticeKey = 'HKCU:\Software\Classes\AppUserModelId\dev.busyholm.desktop'
function Login-Entry { return $RunKeys | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).Busyholm } | Where-Object { $_ } | Select-Object -First 1 }
# Counted by itself, and imported.
function Turns {
  try { $l = Json "$Data\ledger.json"; $n = 0; foreach ($d in @($l.days.PSObject.Properties) + @($l.backfill.days.PSObject.Properties)) { if ($d) { $n += [int]$d.Value.claude.turns + [int]$d.Value.codex.turns } }; return $n } catch { return -1 }
}

# ---- the day ------------------------------------------------------------------------------------
$Steps = [ordered]@{
  'onboarding' = {
    Start-App
    $w = Window 'Busyholm Settings' 30
    Rec 'the first start opens the setup' ([bool]$w -and (Says $w 'Welcome to Busyholm')); Picture 'setup'
    Press $w 'Get started'
    Rec 'the setup finds Claude Code and Codex' ((Says $w 'Connect your agents') -and -not (Says $w 'Not found on this computer' 0) ); Picture 'choose'
    $line = Find $w '*tatus line*' $Kinds::CheckBox 3
    if ($line -and $line.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -ne 'On') { Press $w '*tatus line*' $Kinds::CheckBox }
    Press $w 'Preview changes'
    Rec 'it shows the changes first and writes nothing' ((Says $w 'Here is exactly what changes') -and ([IO.File]::ReadAllText("$Claude\settings.json") -eq $OwnSettings)); Picture 'preview'
    Press $w 'Connect'
    [void](Says $w 'One more step for Codex')
    $s = Json "$Claude\settings.json"
    Rec 'Connect writes the hooks of Claude Code and Codex' ((@($s.hooks.PSObject.Properties).Count -eq 13) -and (@((Json "$Codex\hooks.json").hooks.PSObject.Properties).Count -eq 10) -and $s.model -eq 'opus')
    Rec 'and the status line' ($s.statusLine.command -match 'busyholm-hook') $s.statusLine.command
    Press $w 'Continue'; [void](Says $w 'Start from your past activity')
    Press $w 'Import past counts*' $Kinds::CheckBox; Press $w 'Continue'
    [void](Says $w 'Where the island lives'); Rec 'the click sentence is the one for Windows' (Says $w 'Clicks pass through ?\.'); Press $w 'Continue'
    [void](Says $w "You're set"); Press $w 'Open Busyholm'
    Rec 'the setup window closes and the app still answers' ((Gone 'Busyholm Settings') -and (Answers))
  }
  'import' = {
    Rec 'the import of past activity counts 5 turns' ([bool](Wait-For 40 { $l = [IO.File]::ReadAllText("$Data\ledger.json"); $l -match 'imported_at' -and $l -notmatch 'BHCANARY' }) -and (Turns) -eq 5) ([string](Turns))
  }
  'a turn of Claude Code' = {
    Mark; Claude-Hook 'SessionStart'; Claude-Hook 'UserPromptSubmit' @{ prompt = 'BHCANARY' }
    Rec 'Claude Code: a resident comes' ([bool](Event 'snapshot' { param($d) $d.agents -ge 1 -and $d.needs_you -eq 0 }))
    Mark; Claude-Hook 'PermissionRequest' @{ tool_name = 'Bash'; tool_input = @{ command = 'BHCANARY' } }
    Rec 'Claude Code: it waits for you' ([bool](Event 'snapshot' { param($d) $d.needs_you -eq 1 }))
    Rec 'a notice of Windows is shown' ([bool](Event 'notification' { param($d) $d.shown }) -and -not (Event 'notification_error' { $true } 1)); Picture 'notice'
    Rec 'Windows knows whose notice it is, else it drops it' ((Get-ItemProperty $NoticeKey -ErrorAction SilentlyContinue).DisplayName -eq 'Busyholm')
    Tray $false; $p = Window 'Busyholm' 8
    Rec 'a click on the tray opens the panel, which names the agent' ([bool]$p -and [bool](Find $p 'Claude Code*' $Kinds::ListItem)); Picture 'panel'
    [BhDay]::Click(300, 200, $false)
    Rec 'a click elsewhere closes the panel and the app still answers' ((Gone 'Busyholm') -and (Answers))
    $before = Turns; Mark
    Claude-Hook 'PostToolUse' @{ tool_name = 'Bash' }; Rec 'Claude Code: the answer ends the wait' ([bool](Event 'snapshot' { param($d) $d.needs_you -eq 0 }))
    Claude-Hook 'Stop'
    Rec 'Claude Code: the finished turn is counted' ([bool](Wait-For 10 { (Turns) -eq $before + 1 })) "$before, then $(Turns)"
  }
  'a turn of Codex' = {
    Mark; Codex-Hook 'SessionStart'; Codex-Hook 'UserPromptSubmit' @{ prompt = 'BHCANARY' }
    Rec 'Codex: a resident comes' ([bool](Event 'snapshot' { param($d) $d.agents -ge 2 }))
    Mark; Codex-Hook 'PermissionRequest' @{ tool_name = 'shell' }
    Rec 'Codex: it waits for you' ([bool](Event 'snapshot' { param($d) $d.needs_you -eq 1 }))
    $before = Turns; Mark
    Codex-Hook 'PostToolUse' @{ tool_name = 'shell' }; Codex-Hook 'Stop'
    Rec 'Codex: the finished turn is counted and the wait is over' ([bool](Event 'snapshot' { param($d) $d.needs_you -eq 0 }) -and [bool](Wait-For 10 { (Turns) -eq $before + 1 })) "$before, then $(Turns)"
  }
  'tray menu' = {
    Tray-Menu 'Open Busyholm'; $d = Window 'Busyholm' 10
    Rec 'tray menu: the Busyholm window opens' ([bool]$d -and [bool](Find $d 'Claude Code*' $Kinds::ListItem)); Picture 'details'
    $d.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
    Rec 'closing it leaves the app running' ((Gone 'Busyholm') -and (Answers))
    Mark; Tray-Menu 'Show strip'; $off = Event 'strip_visibility' { param($x) -not $x.visible }; Mark; Tray-Menu 'Show strip'
    Rec 'tray menu: the strip goes and comes back' ([bool]$off -and [bool](Event 'strip_visibility' { param($x) $x.visible }))
    Mark; Tray-Menu 'Start ambient scene'; $open = Event 'ambient' { param($x) $x.open }; Start-Sleep -Seconds 3; Picture 'ambient'
    $h = [BhDay]::Find($script:Proc.Id, 'Busyholm', [NullString]::Value)
    Rec 'the scene covers the whole display' ([BhDay]::Paints($h) -eq [BhDay]::Display($h)) "$([BhDay]::Paints($h)) of $([BhDay]::Display($h))"
    Mark; [BhDay]::Keys(0x41); $shut = Event 'ambient' { param($x) -not $x.open }
    Rec 'tray menu: the ambient scene starts, and a key ends it' ([bool]$open -and [bool]$shut -and (Answers))
  }
  'settings, login and quitting' = {
    Tray-Menu 'Settings...'; $w = Window 'Busyholm Settings' 10
    Rec 'tray menu: Settings opens and says what the import did' ([bool]$w -and (Says $w "Founders' Stone")); Picture 'settings'
    Press $w 'Open Busyholm at login*' @($Kinds::CheckBox, $Kinds::Button)   # a switch
    Rec 'the switch adds the login entry' ([bool](Wait-For 6 { Login-Entry })) ([string](Login-Entry))
    Tray-Menu 'Quit Busyholm'
    Rec 'Quit ends the app' ($script:Proc.WaitForExit(15000))
  }
  'login, update, shortcut and a second start' = {
    $s = Json "$Data\settings.json"; $s.ambient.shortcut = 'CommandOrControl+Shift+B'; Write-Text "$Data\settings.json" ($s | ConvertTo-Json -Depth 20 -Compress)
    $hook = Join-Path $App 'busyholm-hook.exe'; $bytes = [IO.File]::ReadAllBytes($hook) + [byte[]](0); [IO.File]::WriteAllBytes($hook, $bytes)   # another version
    # The way Explorer runs the entry: the whole line, split like any command line.
    $entry = Login-Entry; Mark
    $started = ([wmiclass]'Win32_Process').Create($entry, $null, $null)
    $script:Proc = if ($started.ReturnValue -eq 0) { Get-Process -Id $started.ProcessId } else { $null }
    Rec 'the login entry starts this app' ($script:Proc -and $script:Proc.Path -eq $Exe) "$($started.ReturnValue) $entry"
    if ($script:Proc) { Stop-Process -Id $script:Proc.Id -Force; $script:Proc.WaitForExit() }
    Start-App
    $same = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$Data\bin\busyholm-hook.exe")) -eq [Convert]::ToBase64String($bytes)
    Rec 'after an update the hooks use the new helper' ($same -and [bool](Event 'shim_refreshed' { $true } 5))
    Mark; Claude-Hook 'UserPromptSubmit' @{ prompt = 'BHCANARY' }; Rec 'and still arrive' ([bool](Event 'snapshot' { param($d) $d.agents -ge 1 }))
    Mark; [BhDay]::Keys(0x11, 0x10, 0x42); $open = Event 'ambient' { param($x) $x.open }; Start-Sleep -Seconds 2; [BhDay]::Keys(0x1B)
    Rec 'the shortcut starts the scene, Escape ends it' ([bool]$open -and [bool](Event 'ambient' { param($x) -not $x.open }) -and (Answers))
    $second = Start-Process -FilePath $Exe -PassThru
    Rec 'a second start opens the window of the first and ends' ($second.WaitForExit(15000) -and [bool](Window 'Busyholm' 10) -and (Answers))
  }
  'delete everything' = {
    Tray-Menu 'Settings...'; $w = Window 'Busyholm Settings' 10
    Press $w 'Delete everything'; [void](Says $w 'Delete everything Busyholm keeps'); Picture 'delete'; Press $w 'Delete everything'
    Rec 'Delete everything ends the app' ($script:Proc.WaitForExit(20000))
    $left = @(Get-ChildItem -Recurse -Force -LiteralPath $Data -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName.Substring($Data.Length) })
    Rec 'the data folder is gone' (-not (Test-Path -LiteralPath $Data)) ($left -join ' ')
    Rec 'the settings of Claude Code are as before, byte for byte' ([IO.File]::ReadAllText("$Claude\settings.json") -eq $OwnSettings)
    Rec 'the hooks of Codex, the login entry and the name of the notices are gone' (-not (Test-Path -LiteralPath "$Codex\hooks.json") -and -not (Login-Entry) -and -not (Test-Path $NoticeKey))
  }
}
try {
  foreach ($s in $Steps.Keys) {
    Write-Host "--- $s"
    try { & $Steps[$s] } catch { Rec "$s goes through" $false ("$_ " + $_.InvocationInfo.PositionMessage) ; Picture "failed $s"; if (-not $script:Proc -or $script:Proc.HasExited) { try { Start-App } catch { } } }
  }
  $leak = @(Get-ChildItem -Recurse -File $OutDir -Include *.log, *.json | Where-Object { $_.FullName -notlike "$Claude*" -and $_.FullName -notlike "$Codex*" } | Select-String -SimpleMatch 'BHCANARY')
  Rec 'no text of an agent is in the log or the data' ($leak.Count -eq 0)
} finally {
  if ($script:Proc -and -not $script:Proc.HasExited) { Stop-Process -Id $script:Proc.Id -Force }
  Remove-ItemProperty $RunKeys -Name Busyholm -ErrorAction SilentlyContinue; Remove-Item $NoticeKey -ErrorAction SilentlyContinue
}
$bad = @($Results | Where-Object { -not $_.ok }).Count
Write-Host "first day: $($Results.Count) checks, $bad failed -> $OutDir"
exit $(if ($bad) { 1 } else { 0 })
