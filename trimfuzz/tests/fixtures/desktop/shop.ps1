# A small shop made with WinForms, without a bug.
Add-Type -AssemblyName System.Windows.Forms
$window = New-Object System.Windows.Forms.Form
$window.Text = "Shop"
$add = New-Object System.Windows.Forms.Button
$add.Text = "Add"
$add.Add_Click({ $window.Text = "Shop, one more" })
$about = New-Object System.Windows.Forms.Button
$about.Text = "About"
$about.Top = 40
$about.Add_Click({ [void][System.Windows.Forms.MessageBox]::Show("A shop") })
$window.Controls.AddRange(@($add, $about))
[void]$window.ShowDialog()
