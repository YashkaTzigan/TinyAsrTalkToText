// Offline smoke fixture. Rebuild with Node, using this directory as <dir>:
// npm install --prefix <dir>/deps --no-save --ignore-scripts --no-audit --no-fund lexical@0.42.0 @lexical/plain-text@0.42.0 esbuild@0.25.12
// node <dir>/build.cjs
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const esbuild = require('./deps/node_modules/esbuild');
const modules = path.join(__dirname, 'deps', 'node_modules');
const version = '0.42.0';
for (const name of ['lexical', '@lexical/plain-text']) {
    if (require(path.join(modules, name, 'package.json')).version !== version) {
        throw new Error(`Expected ${name}@${version}`);
    }
}

// Keep the smoke logic readable in the generated page; only bundle the npm libraries.
function smoke({ createEditor, $getRoot, $createParagraphNode, $createTextNode, registerPlainText }) {
    const field = document.querySelector('[role=textbox]');
    const { token, mode, text } = field.dataset;
    const name = token.startsWith('@') ? 'LexicalSmoke' : token;
    const sample = text.startsWith('@') ? 'Диктовка №7' : text;
    const empty = mode === 'empty';
    const initial = empty ? '' : 'до[]после';
    const expected = empty ? sample : `до[${sample}]после`;
    let failed = false;
    let observed = null;
    function fail() {
        failed = true;
        document.title = `${name}-error`;
    }
    window.addEventListener('error', fail);
    window.addEventListener('unhandledrejection', fail);
    if (!mode.startsWith('@') && !['', 'default', 'lexical', 'empty'].includes(mode)) {
        document.title = `${name}-unsupported`;
        return;
    }
    const editor = createEditor({ namespace: 'OfflinePasteSmoke', onError: fail });
    registerPlainText(editor);
    editor.setRootElement(field);
    editor.update(() => {
        const paragraph = $createParagraphNode();
        $getRoot().clear().append(paragraph);
        if (!empty) paragraph.append($createTextNode(initial));
    }, { discrete: true });

    function status() {
        if (failed) return;
        const active = document.hasFocus() && document.activeElement === field;
        const current = editor.getEditorState().read(() => $getRoot().getTextContent());
        const result = !active ? 'inactive' :
            observed === expected && current === expected ? 'pass' :
            current === initial && observed === null ? 'ready' : 'unexpected-input';
        document.title = `${name}-${result}`;
    }
    // An initial DOM match or a paste event alone must never count as success.
    editor.registerTextContentListener(value => {
        observed = value;
        field.dataset.stateMatch = String(value === expected);
        status();
    });
    field.addEventListener('paste', event => {
        field.dataset.paste = event.isTrusted ? 'trusted' : 'synthetic';
    }, true);
    field.focus();
    editor.update(() => {
        const paragraph = $getRoot().getFirstChildOrThrow();
        if (empty) paragraph.selectStart();
        else paragraph.getFirstChildOrThrow().select(3, 3);
    }, { discrete: true });
    status();
    setInterval(status, 30);
}

const bundle = esbuild.buildSync({
    stdin: {
        resolveDir: __dirname,
        contents: `export { createEditor, $getRoot, $createParagraphNode, $createTextNode } from 'lexical';
                   export { registerPlainText } from '@lexical/plain-text';`,
    },
    nodePaths: [modules],
    bundle: true, platform: 'browser', format: 'iife', globalName: 'SmokeLexical',
    define: { 'process.env.NODE_ENV': '"production"' },
    minify: true, write: false, legalComments: 'inline',
});
const script = `${bundle.outputFiles[0].text}\n(${smoke.toString()})(SmokeLexical);`.replace(/\r\n/g, '\n');
if (/<\/script/i.test(script)) throw new Error('Unexpected closing script tag');
const digest = crypto.createHash('sha256').update(script).digest('base64');
const licenses = ['lexical', '@preact/signals-core'].map(name =>
    `${name}\n${fs.readFileSync(path.join(modules, name, 'LICENSE'), 'utf8')}`
).join('\n');
const html = `<!doctype html>
<html lang="ru">
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'sha256-${digest}'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<title>LexicalSmoke-loading</title>
<!-- Official lexical and @lexical/plain-text ${version}, not the ZCode component. -->
<div role="textbox" aria-multiline="true" contenteditable="true" spellcheck="false" data-testid="v4-composer-input" data-token="@NAME@" data-mode="@CASE@" data-text="@TEXT@"></div>
<script>${script}</script>
<!--
${licenses}
-->
</html>
`;
fs.writeFileSync(path.join(__dirname, 'lexical_field.html'), html);
