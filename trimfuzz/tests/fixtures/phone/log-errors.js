// Changes the C++ file that the template of react-native-windows makes, so that the app writes its JavaScript errors to
// stderr. Without it a release build tells nobody about them. README.md shows the same lines.
const fs = require('fs');
const [file] = process.argv.slice(2);
const LOGGER = `
  settings.NativeLogger([](auto level, winrt::hstring const &message) {
    if (level < winrt::Microsoft::ReactNative::LogLevel::Error) return;
    auto text = winrt::to_string(message) + "\\n";
    DWORD written;
    WriteFile(GetStdHandle(STD_ERROR_HANDLE), text.data(), static_cast<DWORD>(text.size()), &written, nullptr);
  });
`;
const before = fs.readFileSync(file, 'utf8');
const after = before.replace(/^ *settings\.PackageProviders\(\)\.Append\(.*\r?\n/m, line => line + LOGGER);
if (after === before) throw new Error(`no place for the logger in ${file}`);
fs.writeFileSync(file, after);
