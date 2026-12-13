// The HTTP boundary test compares this fixture with the compiled asset byte for byte.
const fs = require('node:fs');
const path = require('node:path');
const ui = path.join(__dirname, '../src/ui');

function asset(name) {
  if (name === 'workspace.css') return fs.readFileSync(path.join(ui, name), 'utf8');
  if (name !== 'workspace.js') throw Error('Unknown workspace asset');
  return fs.readdirSync(ui).filter(file => file.endsWith('.js')).sort()
    .map(file => fs.readFileSync(path.join(ui, file), 'utf8')).join('');
}

module.exports = { asset, styles: '<style>' + asset('workspace.css') + '</style>' };
