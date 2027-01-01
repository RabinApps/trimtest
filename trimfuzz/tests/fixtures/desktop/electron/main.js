const { app, BrowserWindow, dialog, ipcMain } = require("electron");
const page = process.argv.find((a) => a.endsWith(".html")) || "index.html";
app.whenReady().then(() => {
  ipcMain.on("pay", (_, n) => { if (n >= 2) process.crash(); });
  ipcMain.on("ask", (event) => { event.returnValue = dialog.showMessageBoxSync({ message: "Sure?" }); });
  new BrowserWindow({ webPreferences: { nodeIntegration: true, contextIsolation: false } }).loadFile(page);
});
app.on("window-all-closed", () => app.quit());
