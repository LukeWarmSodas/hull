param($to, $seconds)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force $to | Out-Null
$end = (Get-Date).AddSeconds($seconds)
$i = 0
while ((Get-Date) -lt $end) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $p = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($p)
  try { $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size) } catch {}
  $p.Save("$to/$('{0:d3}' -f $i).png")
  $g.Dispose(); $p.Dispose(); $i++
  Start-Sleep -Milliseconds 250
}
