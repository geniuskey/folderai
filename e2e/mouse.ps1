# Moves the real mouse. Reads one command per line and answers each with one line.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Native {
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr window, ref Point point);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr w, int x, int y, int cx, int cy, bool paint);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr window, uint flags);
}
'@
[void][Native]::SetProcessDPIAware()
[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$buttons = @{ left = 2, 4; right = 8, 16 }
$keys = @{ ctrl = 0x11; shift = 0x10; escape = 0x1B }

function Find-Explorer($folder) {
  foreach ($window in (New-Object -ComObject Shell.Application).Windows()) {
    if ($window.Document.Folder.Self.Path -eq $folder) { return [IntPtr]$window.HWND }
  }
}

while ($null -ne ($line = [Console]::In.ReadLine())) {
  try {
    $a = $line | ConvertFrom-Json
    $result = switch ($a.do) {
      'place' {
        $window = if ($a.folder) { Find-Explorer $a.folder } else { (Get-Process -Id $a.process).MainWindowHandle }
        if ($window) {
          [void][Native]::ShowWindow($window, 9)
          [void][Native]::MoveWindow($window, $a.x, $a.y, $a.width, $a.height, $true)
          $origin = New-Object Native+Point
          [void][Native]::ClientToScreen($window, [ref]$origin)
          @{ window = [long]$window; x = $origin.X; y = $origin.Y }
        }
      }
      'item' {
        # Where Explorer shows a file.
        $root = [Windows.Automation.AutomationElement]::FromHandle([IntPtr]$a.window)
        $named = New-Object Windows.Automation.PropertyCondition(
          [Windows.Automation.AutomationElement]::NameProperty, $a.name)
        $list = New-Object Windows.Automation.PropertyCondition(
          [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::ListItem)
        $both = New-Object Windows.Automation.AndCondition($named, $list)
        $found = $root.FindFirst([Windows.Automation.TreeScope]::Descendants, $both)
        if ($found) {
          $r = $found.Current.BoundingRectangle
          @{ x = [int]$r.X; y = [int]$r.Y; width = [int]$r.Width; height = [int]$r.Height }
        }
      }
      'at' {
        $point = New-Object Native+Point
        $point.X = $a.x
        $point.Y = $a.y
        [long][Native]::GetAncestor([Native]::WindowFromPoint($point), 2)
      }
      'move' {
        [void][Native]::SetCursorPos($a.x, $a.y)
        # Unlike setting the position, this counts as input.
        [Native]::mouse_event(1, 0, 0, 0, [UIntPtr]::Zero)
        $true
      }
      'down' { [Native]::mouse_event($buttons[$a.button][0], 0, 0, 0, [UIntPtr]::Zero); $true }
      'up' { [Native]::mouse_event($buttons[$a.button][1], 0, 0, 0, [UIntPtr]::Zero); $true }
      'press' { [Native]::keybd_event($keys[$a.key], 0, 0, [UIntPtr]::Zero); $true }
      'release' { [Native]::keybd_event($keys[$a.key], 0, 2, [UIntPtr]::Zero); $true }
      'shot' {
        $bitmap = New-Object Drawing.Bitmap 1920, 1080
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen(0, 0, 0, 0, $bitmap.Size)
        $bitmap.Save($a.file)
        $graphics.Dispose()
        $bitmap.Dispose()
        $true
      }
    }
    # No output at all would otherwise turn into {}.
    $answer = @{ ok = if ($null -eq $result) { $null } else { $result } }
  } catch {
    $answer = @{ error = "$_" }
  }
  [Console]::Out.WriteLine((ConvertTo-Json $answer -Compress))
}
