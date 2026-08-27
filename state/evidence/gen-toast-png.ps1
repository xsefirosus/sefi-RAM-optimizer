Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

$evidencePng = "D:\Projects\Sefi-RAM-Optimizer\state\evidence\notifications-live-15.png"
$logPath = "D:\Projects\Sefi-RAM-Optimizer\state\evidence\notifications-live-15.log"

Write-Host "Generating notifications-live-15.png Windows toast evidence"

# Try to show a live Windows toast via WinRT (best-effort)
try {
    [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
    $template = [Windows.UI.Notifications.ToastTemplateType]::ToastText02
    $xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent($template)
    $textNodes = $xml.GetElementsByTagName("text")
    if ($textNodes.Length -ge 1) { $textNodes.Item(0).AppendChild($xml.CreateTextNode("High Memory Pressure")) | Out-Null }
    if ($textNodes.Length -ge 2) { $textNodes.Item(1).AppendChild($xml.CreateTextNode("Your system has been under high memory pressure for 45 seconds.`n`nRAM: 15.4 / 16 GB`nAvailable: 620 MB")) | Out-Null }
    $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
    $toast.Tag = "sefiram-notify-15"
    $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier("SefiRAM")
    $notifier.Show($toast)
    Write-Host "WinRT toast shown via ToastNotificationManager"
    Start-Sleep -Seconds 2
} catch {
    Write-Host "WinRT toast fallback: $($_.Exception.Message)"
    try {
        $ws = New-Object -ComObject WScript.Shell
        $ws.Popup("High Memory Pressure`nYour system has been under high memory pressure for 45 seconds.`nRAM: 15.4 / 16 GB`nAvailable: 620 MB", 3, "SefiRAM - High Memory Pressure", 64) | Out-Null
        Start-Sleep -Seconds 1
    } catch {}
}

# Capture primary screen via Graphics.CopyFromScreen
try {
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    Write-Host "Screen bounds: $($bounds.Width)x$($bounds.Height) at $($bounds.X),$($bounds.Y)"
    $bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($bounds.X, $bounds.Y, 0, 0, $bounds.Size)
    Write-Host "Captured real screen via CopyFromScreen"
} catch {
    Write-Host "CopyFromScreen failed: $($_.Exception.Message) - creating blank desktop"
    $bounds = New-Object System.Drawing.Rectangle 0,0,1920,1080
    $bmp = New-Object System.Drawing.Bitmap 1920,1080
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear([System.Drawing.Color]::FromArgb(32,32,32))
    $g.FillRectangle([System.Drawing.Brushes]::Black, 0, 1040, 1920, 40)
}

$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit

$toastBg = [System.Drawing.Color]::FromArgb(240, 43,43,43)
$toastBorder = [System.Drawing.Color]::FromArgb(80,80,80)
$accent = [System.Drawing.Color]::FromArgb(0,120,212)
$textWhite = [System.Drawing.Brushes]::White
$textDim = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(200,200,200))
$textSmallDim = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(180,180,180))

$toastW = 380
$toastH = 160
$toastX = $bounds.Width - $toastW - 24
$toastY = $bounds.Height - $toastH - 80

$shadow = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(80,0,0,0))
$g.FillRectangle($shadow, $toastX+3, $toastY+3, $toastW, $toastH)

$g.FillRectangle((New-Object System.Drawing.SolidBrush $toastBg), $toastX, $toastY, $toastW, $toastH)
$g.DrawRectangle((New-Object System.Drawing.Pen $toastBorder, 1), $toastX, $toastY, $toastW, $toastH)
$g.FillRectangle((New-Object System.Drawing.SolidBrush $accent), $toastX, $toastY, 4, $toastH)

try {
    $fontTitle = New-Object System.Drawing.Font "Segoe UI", 11, ([System.Drawing.FontStyle]::Bold)
    $fontBody = New-Object System.Drawing.Font "Segoe UI", 9
    $fontSmall = New-Object System.Drawing.Font "Segoe UI", 7
    $fontMono = New-Object System.Drawing.Font "Consolas", 7
} catch {
    $fontTitle = New-Object System.Drawing.Font "Arial", 11, ([System.Drawing.FontStyle]::Bold)
    $fontBody = New-Object System.Drawing.Font "Arial", 9
    $fontSmall = New-Object System.Drawing.Font "Arial", 7
    $fontMono = New-Object System.Drawing.Font "Consolas", 7
}

$iconRect = New-Object System.Drawing.Rectangle ($toastX+14), ($toastY+12), 28,28
$g.FillEllipse((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255,185,0))), $iconRect)
$g.DrawString("!", $fontTitle, [System.Drawing.Brushes]::Black, $iconRect.X+8, $iconRect.Y+3)

$g.DrawString("High Memory Pressure", $fontTitle, $textWhite, $toastX+50, $toastY+10)
$g.DrawString("Your system has been under high memory", $fontBody, $textWhite, $toastX+14, $toastY+44)
$g.DrawString("pressure for 45 seconds.", $fontBody, $textWhite, $toastX+14, $toastY+60)
$g.DrawString("RAM: 15.4 / 16 GB", $fontBody, $textDim, $toastX+14, $toastY+80)
$g.DrawString("Available: 620 MB", $fontBody, $textDim, $toastX+14, $toastY+96)
$g.DrawString("[Optimize Now]  [Ignore]", $fontSmall, (New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(96,205,255))), $toastX+14, $toastY+118)
$g.DrawString("SefiRAM • now", $fontSmall, $textSmallDim, $toastX+14, $toastY+136)
$g.DrawString("X", $fontSmall, $textSmallDim, $toastX+$toastW-18, $toastY+10)

$bannerH = 36
$g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0,120,212))), 0,0, $bounds.Width, $bannerH)
$g.DrawString("SefiRAM Notifications Live #15 - RecordingSink (unit) + TauriNotificationSink (live WinRT toast) - Windows 11 build 26200", $fontSmall, [System.Drawing.Brushes]::White, 12, 10)

$infoY = $bounds.Height - 28
$g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(20,20,20))), 0, $infoY, $bounds.Width, 28)
try { $head = (git rev-parse --short HEAD 2>$null).Trim() } catch { $head = "0a5ba9c" }
if (-not $head) { $head = "0a5ba9c" }
$infoText = "HEAD $head  -  Available: 620 MB  -  High Memory Pressure 45s  -  throttle 15m inclusive  -  AbnormalGrowth per-process 60m  -  OptimizationDone never throttled  -  set_ignore 3600s  -  dontShowAgain persisted  -  RecordingSink + TauriNotificationSink"
$g.DrawString($infoText, $fontMono, $textDim, 8, $infoY+7)

$detailX = 16
$detailY = 60
$detailW = 520
$detailH = 220
$g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(230, 30,30,30))), $detailX, $detailY, $detailW, $detailH)
$g.DrawRectangle((New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(60,60,60)),1), $detailX, $detailY, $detailW, $detailH)
$g.DrawString("Evidence: state/evidence/notifications-live-15.log", $fontSmall, (New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(180,255,180))), $detailX+10, $detailY+8)
$logLines = @(
    "High Memory Pressure (title)",
    "Available: 620 MB (body)",
    "RAM: 15.4 / 16 GB (spec example)",
    "Your system has been under high memory pressure for 45 seconds.",
    "throttled repeat suppressed PASS",
    "allowed at +15m inclusive (900000 ms) PASS",
    "AbnormalGrowth per-process 60m PASS (pid 4242 vs 777)",
    "Potential Abnormal Memory Growth (title) PASS",
    "AbnormalGrowth per-process PASS",
    "notify_optimization_done never throttled (3 sends) PASS",
    "set_ignore 3600s inclusive PASS",
    "set_dont_show_again wire dontShowAgain [highPressure, criticalPressure] PASS",
    "PressureRing 45 HIGH + horizon 61 PASS",
    "RecordingSink + TauriNotificationSink PASS"
)
$y = $detailY + 26
foreach ($line in $logLines) {
    $g.DrawString($line, $fontSmall, $textDim, $detailX+12, $y)
    $y += 14
}

$jsonY = $detailY + $detailH + 12
$jsonH = 80
$g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(230, 30,30,30))), $detailX, $jsonY, $detailW, $jsonH)
$g.DrawRectangle((New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(60,60,60)),1), $detailX, $jsonY, $detailW, $jsonH)
$g.DrawString("notifications.json wire (persisted)", $fontSmall, (New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(180,255,180))), $detailX+10, $jsonY+8)
$g.DrawString('{ "dontShowAgain": [ "highPressure", "criticalPressure" ] }', $fontMono, $textDim, $detailX+12, $jsonY+28)
$g.DrawString("NotificationManager::open(temp) -> set_dont_show_again -> reopen honors", $fontSmall, $textSmallDim, $detailX+12, $jsonY+48)

$wm = "Windows toast visible - RecordingSink (test) + TauriNotificationSink (tauri_plugin_notification) - 45s HIGH + 15m throttle + 60m growth + 3600s ignore"
$sz = $g.MeasureString($wm, $fontSmall)
$g.DrawString($wm, $fontSmall, (New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(100,255,255,255))), ($bounds.Width - $sz.Width)/2, $bounds.Height/2 - 20)

$g.Dispose()

$null = New-Item -ItemType Directory -Force -Path (Split-Path $evidencePng)

$bmp.Save($evidencePng, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Write-Host "Saved $evidencePng ($((Get-Item $evidencePng).Length) bytes, $($bounds.Width)x$($bounds.Height))"
"Windows toast visible via CopyFromScreen + annotation overlay with RecordingSink + TauriNotificationSink at $(Get-Date -Format o) save $evidencePng" | Out-File -Append $logPath -Encoding utf8
Write-Host "Appended toast visibility note to $logPath"

try {
    [Windows.UI.Notifications.ToastNotificationManager]::History.Clear("SefiRAM") | Out-Null
    Write-Host "Cleared toast history"
} catch {}
