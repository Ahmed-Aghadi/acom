// Keep the requested engine and its executable together across the browser suites.
const browserName = process.env.ACOM_UI_BROWSER || 'chromium';
if (!['chromium', 'webkit'].includes(browserName)) {
  throw new Error('ACOM_UI_BROWSER must be chromium or webkit');
}
// WebKit permits writes from a click and only exposes the read grant.
const clipboardPermissions = browserName === 'webkit' ? ['clipboard-read'] : ['clipboard-read', 'clipboard-write'];
function launchBrowser() {
  const playwright = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const executablePath = process.env['PLAYWRIGHT_' + browserName.toUpperCase()] || undefined;
  return playwright[browserName].launch({ headless: true, executablePath });
}
module.exports = { browserName, launchBrowser, clipboardPermissions };
