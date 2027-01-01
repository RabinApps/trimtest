const { app, BrowserWindow, dialog, ipcMain, Menu } = require("electron");
const page = process.argv.find((a) => a.endsWith(".html")) || "index.html";
const kept = [];
app.whenReady().then(() => {
  ipcMain.on("pay", (_, n) => { if (n >= 2) process.crash(); });
  ipcMain.on("ask", (event) => { event.returnValue = dialog.showMessageBoxSync({ message: "Sure?" }); });
  // Later than `hang` in the test, and soon after it.
  ipcMain.on("slow", (event) => setTimeout(() => { event.returnValue = 1; }, 2600));
  // Electron itself answers once the event is collected as garbage.
  ipcMain.on("forgotten", (event) => kept.push(event));
  new BrowserWindow({ webPreferences: { nodeIntegration: true, contextIsolation: false } }).loadFile(page);
  if (page === "dialogs.html") {
    // Its buttons are all there is to press.
    Menu.setApplicationMenu(null);
    // Many apps keep a window for later, which has no page yet.
    new BrowserWindow({ show: false });
  }
});
app.on("window-all-closed", () => app.quit());
