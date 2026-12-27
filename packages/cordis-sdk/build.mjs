// Offline, single-entry compiler. Only the checked-out compiler is loaded.
// No package manager, plugin module or project configuration is executed.
import { createHash } from 'node:crypto'
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, extname, join, resolve } from 'node:path'
import { createSDK } from './index.mjs'
import { validateManifest } from './manifest.mjs'

const sdk = import.meta.dirname
const web = resolve(sdk, '../../apps/web')
const limit = 8 * 1024 * 1024

function check(condition, reason) {
  if (!condition) throw new Error(reason)
}

function read(path) {
  const meta = lstatSync(path)
  check(meta.isFile() && meta.nlink === 1 && realpathSync(path) === path && meta.size <= limit,
    'Expected an ordinary, unlinked file no larger than 8 MiB')
  // Keep a UTF-8 BOM in the decoded string: --check compares exact file bytes.
  return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(readFileSync(path))
}

function compiler() {
  const version = JSON.parse(read(join(web, 'package-lock.json'))).packages['node_modules/typescript'].version
  const directory = join(web, 'node_modules/typescript')
  check(existsSync(directory), 'The offline TypeScript compiler is missing from apps/web/node_modules')
  check(JSON.parse(read(join(directory, 'package.json'))).version === version,
    'Local TypeScript does not match the Web lockfile')
  const ts = createRequire(import.meta.url)(join(directory, 'lib/typescript.js'))
  check(ts.version === version, 'TypeScript compiler version mismatch')
  return ts
}

function checkImports(ts, file) {
  const names = new Set()
  let manifest = false
  let apply = false
  function inspect(node) {
    check(node.kind !== ts.SyntaxKind.ImportKeyword && !ts.isImportEqualsDeclaration(node)
      && !ts.isExportDeclaration(node) && !ts.isExportAssignment(node)
      && !(ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'require'),
      'The plugin must be a self-contained ES module')
    ts.forEachChild(node, inspect)
  }
  for (const row of file.statements) {
    if (ts.isImportDeclaration(row)) {
      const from = row.moduleSpecifier.text
      const clause = row.importClause
      if (from === './manifest.json') {
        check(!manifest && clause?.name?.text === 'manifest' && !clause.namedBindings
          && !clause.isTypeOnly, 'Use the default manifest import')
        manifest = true
      } else {
        check(from === '@agentdrome/cordis-sdk' && clause && !clause.name && clause.namedBindings
          && ts.isNamedImports(clause.namedBindings), 'Only SDK and manifest imports are supported')
        for (const element of clause.namedBindings.elements) {
          if (clause.isTypeOnly || element.isTypeOnly) continue
          const name = element.name.text
          check(!element.propertyName && ['definePlugin', 'PluginError'].includes(name),
            'Use named SDK exports without aliases')
          names.add(name)
        }
      }
      continue
    }
    inspect(row)
    if (!row.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword)) continue
    const declarations = ts.isVariableStatement(row) && row.declarationList
    const variable = declarations && declarations.declarations[0]
    const init = variable && variable.initializer
    check(!apply && declarations && (declarations.flags & ts.NodeFlags.Const)
      && declarations.declarations.length === 1 && variable.name.text === 'apply'
      && init && ts.isCallExpression(init) && ts.isIdentifier(init.expression)
      && init.expression.text === 'definePlugin' && init.arguments.length === 2
      && ts.isIdentifier(init.arguments[0]) && init.arguments[0].text === 'manifest',
      'Export const apply = definePlugin(manifest, setup)')
    apply = true
  }
  check(manifest && names.has('definePlugin') && apply, 'Missing SDK, manifest or apply entry')
  return [...names]
}

function compile(entry, manifest) {
  const ts = compiler()
  const kind = ['.mjs', '.js'].includes(extname(entry)) ? ts.ScriptKind.JS : ts.ScriptKind.TS
  const file = ts.createSourceFile(entry, read(entry), ts.ScriptTarget.ES2022, true, kind)
  const bindings = checkImports(ts, file)
  const options = {
    allowJs: true, checkJs: true, strict: true, types: [], noEmitOnError: true,
    module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
    target: ts.ScriptTarget.ES2022, newLine: ts.NewLineKind.LineFeed,
    removeComments: true, resolveJsonModule: true, verbatimModuleSyntax: true,
    paths: { '@agentdrome/cordis-sdk': [join(sdk, 'index.d.mts')] },
    outDir: join(dirname(entry), '.virtual-build'),
  }
  const program = ts.createProgram([entry], options)
  const diagnostics = ts.getPreEmitDiagnostics(program)
  if (diagnostics.length) {
    const first = diagnostics[0]
    throw new Error('TS' + first.code + ' ' + ts.flattenDiagnosticMessageText(first.messageText, '\n'))
  }
  let output
  const result = program.emit(program.getSourceFile(entry), (name, text) => {
    if (name.endsWith('.mjs') || name.endsWith('.js')) output = text
  })
  check(!result.emitSkipped && output, 'Compiler did not emit an ESM entry')
  const compiled = ts.createSourceFile('plugin.mjs', output, ts.ScriptTarget.ES2022, true, ts.ScriptKind.JS)
  const body = compiled.statements.filter(row => !ts.isImportDeclaration(row))
    .map(row => row.getText(compiled)).join('\n')
  const bundled = [
    '// Generated offline by @agentdrome/cordis-sdk. Edit the source entry, then rebuild.',
    'const { ' + bindings.join(', ') + ' } = (' + createSDK.toString().replaceAll('\r\n', '\n') + ')()',
    'const manifest = JSON.parse(' + JSON.stringify(JSON.stringify(manifest)) + ')',
    body,
    '',
  ].join('\n')
  check(Buffer.byteLength(bundled) <= limit, 'Generated entry exceeds 8 MiB')
  return bundled
}

function publish(entry, destination, verifyOnly) {
  check(['.mts', '.ts', '.mjs', '.js'].includes(extname(entry)), 'Use one TS or JS entry')
  check(dirname(entry) !== destination, 'Keep generated files separate from sources')
  let ancestor = destination
  while (!existsSync(ancestor)) {
    const parent = dirname(ancestor)
    check(parent !== ancestor && !verifyOnly, 'Output directory does not exist')
    ancestor = parent
  }
  // Reject linked ancestors before mkdir can create anything outside the tree.
  check(realpathSync(ancestor) === ancestor, 'Linked output directory')
  const source = join(dirname(entry), 'manifest.json')
  const manifest = JSON.parse(read(source))
  validateManifest(manifest)
  const files = {
    'manifest.json': JSON.stringify(manifest, null, 2) + '\n',
    'plugin.mjs': compile(entry, manifest),
  }
  files.SHA256SUMS = Object.entries(files).map(([name, body]) =>
    createHash('sha256').update(body).digest('hex') + '  ' + name + '\n').join('')
  if (!verifyOnly) mkdirSync(destination, { recursive: true })
  check(realpathSync(destination) === destination, 'Linked output directory')
  const existing = readdirSync(destination)
  if (verifyOnly || existing.length) {
    check(existing.length === Object.keys(files).length && existing.every(name =>
      Object.hasOwn(files, name) && read(join(destination, name)) === files[name]),
      'Output differs from this build. Use an empty directory to rebuild')
    return
  }
  for (const [name, body] of Object.entries(files)) {
    writeFileSync(join(destination, name), body, { flag: 'wx', mode: 0o644 })
  }
}

try {
  const [entry, action, destination, ...other] = process.argv.slice(2)
  check(entry && ['--output', '--check'].includes(action) && destination && !other.length,
    'Usage: node packages/cordis-sdk/build.mjs ENTRY (--output | --check) DIRECTORY')
  publish(resolve(entry), resolve(destination), action === '--check')
  console.log('Verified Cordis plugin ' + destination)
} catch (error) {
  console.error(error.message)
  process.exitCode = 1
}
