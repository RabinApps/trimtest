const { app, BrowserWindow, ipcMain } = require("electron");
app.whenReady().then(() => {
  ipcMain.on("pay", (_, n) => { if (n >= 2) process.crash(); });
  new BrowserWindow({ webPreferences: { nodeIntegration: true, contextIsolation: false } }).loadFile("index.html");
});
app.on("window-all-closed", () => app.quit());
