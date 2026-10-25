/** `<platform>-<arch>` as the bundle's folders are named: linux-x64, osx-arm64, win-x64. */
function platformDir() {
  const os = { win32: "win", darwin: "osx", linux: "linux" }[process.platform] || process.platform;
  return `${os}-${process.arch}`;
}
module.exports = { platformDir };
