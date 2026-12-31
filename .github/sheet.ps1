Add-Type -AssemblyName System.Drawing
function Show($name, $bmp) {
  $m = New-Object System.IO.MemoryStream
  $enc = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -eq 'image/jpeg'
  $q = New-Object System.Drawing.Imaging.EncoderParameters 1
  $q.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), 60L
  $bmp.Save($m, $enc, $q)
  $t = [Convert]::ToBase64String($m.ToArray())
  for ($i = 0; $i -lt $t.Length; $i += 4000) { "PIC $name " + $t.Substring($i, [Math]::Min(4000, $t.Length - $i)) }
}
$f = @(Get-ChildItem pictures/touch/*.png)
$cols = 8; $w = 256; $h = 192
for ($s = 0; $s * 32 -lt $f.Count; $s++) {
  $part = $f[($s * 32)..([Math]::Min($s * 32 + 31, $f.Count - 1))]
  $b = New-Object System.Drawing.Bitmap ($cols * $w), (4 * $h)
  $g = [System.Drawing.Graphics]::FromImage($b)
  for ($i = 0; $i -lt $part.Count; $i++) {
    $p = [System.Drawing.Image]::FromFile($part[$i].FullName)
    $g.DrawImage($p, ($i % $cols) * $w, [Math]::Floor($i / $cols) * $h, $w - 2, $h - 2); $p.Dispose()
  }
  Show "sheet$s" $b
}
foreach ($n in 'settings-shortcuts-1', 'settings-shortcuts-2') {
  $p = Get-ChildItem pictures/shots -Filter "$n*" | Select-Object -First 1
  if ($p) { Show $n (New-Object System.Drawing.Bitmap $p.FullName) }
}

foreach ($i in 34, 36, 53, 56, 62, 71, 113, 117, 122) {
  if ($i -lt $f.Count) { Show "frame$i" (New-Object System.Drawing.Bitmap $f[$i].FullName) }
}
