# Opens the app on the Windows build machine, clicks through it and takes screenshots.
# The machine has no graphics card, hence the software renderer.
param([string]$Exe, [string]$Out)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$pictures = [Environment]::GetFolderPath("MyPictures")

function New-Photo($path, $w, $h, $color) {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    $bmp = New-Object Drawing.Bitmap $w, $h
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.Clear([Drawing.Color]::FromName($color))
    $g.FillEllipse([Drawing.Brushes]::Gold, $w * 0.6, $h * 0.1, $h * 0.25, $h * 0.25)
    $bmp.Save($path, [Drawing.Imaging.ImageFormat]::Jpeg)
}
function Save-Desktop($name) {
    $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
    [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $bmp.Save("$Out\$name.png")
}
New-Photo "$pictures\a.jpg" 1500 1000 "SteelBlue"
New-Photo "$pictures\b.jpg" 1000 1500 "IndianRed"
New-Photo "$pictures\Urlaub\c.jpg" 1500 1000 "SeaGreen"
New-Photo "$pictures\Urlaub\d.jpg" 1500 1000 "Orchid"

Get-Printer | Format-Table Name, DriverName | Out-String | Write-Host
$env:SLINT_BACKEND = "winit-software"

# 1: does it fill the screen right after starting?
$env:OMA_SCRIPT = "wait; wait; wait; wait; wait; wait; wait; wait"
$app = Start-Process $Exe -PassThru
Start-Sleep 4
Save-Desktop "1-start"
$app.WaitForExit(30000) | Out-Null

# 2: from dropped photos to the check screen, with six impatient clicks.
$drop = "size 1240 800; wait; drop $pictures\a.jpg $pictures\b.jpg; wait; click 880 400; wait; wait"
$env:OMA_SCRIPT = "$drop; shot $Out\2-work.png; burst 1090 45; wait; wait; wait; wait; shot $Out\3-check.png"
$app = Start-Process $Exe -PassThru
if (-not $app.WaitForExit(60000)) { Save-Desktop "stuck"; $app.Kill(); throw "The app did not finish." }

# 3: the printer driver's own window opens in front of ours.
$env:OMA_SCRIPT = "$drop; click 1090 45; wait; wait; wait; wait; click 960 676; " + ("wait; " * 30)
$app = Start-Process $Exe -PassThru
Start-Sleep 14
Save-Desktop "4-driver-window"
if (-not $app.HasExited) { $app.Kill() }

foreach ($f in "1-start", "2-work", "3-check", "4-driver-window") {
    if (-not (Test-Path "$Out\$f.png")) { throw "$f.png is missing" }
}
