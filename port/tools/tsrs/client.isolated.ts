import { expect, mock, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const microsoft = '../../../native/target/tsrs/typescript/packages/vscode-typescript/src';
const disposable = { dispose() {} };
const listener = () => disposable;

class Uri {
	constructor(readonly path: string) { }
	get scheme() { return 'file'; }
	get fsPath() { return this.path; }
	with({ path }: { path: string }) { return new Uri(path); }
	toString() { return `file://${this.path}`; }
}

const sent: unknown[][] = [];
let running = () => {};
let extensionsChanged = () => {};
let options: { initializationOptions: { runExternalCode?: boolean }; middleware: { handleDiagnostics?: (uri: Uri, diagnostics: unknown[], next: (uri: Uri, diagnostics: unknown[]) => void) => void; workspace: { willRenameFiles?: (event: { files: { newUri: Uri }[] }, next: (event: { files: { newUri: Uri }[] }) => Promise<unknown>) => Promise<unknown> } } };
let mdx: object | undefined = {};
const untrusted = new Set<string>();
const config = {
	inspect: () => ({ globalValue: undefined, workspaceValue: undefined, workspaceFolderValue: undefined }),
	update: (...args: unknown[]) => updated.push(args),
};
const updated: unknown[][] = [];
let pick: (items: { title: string }[]) => unknown = () => undefined;
const prompts: string[] = [];
const workspace = {
	isTrusted: true, workspaceFolders: ['a', 'b'].map(uri => ({ uri })), onDidChangeWorkspaceFolders: listener,
	isResourceTrusted: async (uri: string) => !untrusted.has(uri),
	getConfiguration: () => config,
};
mock.module('vscode', () => ({
	Uri,
	workspace,
	ConfigurationTarget: { Global: 1, Workspace: 2, WorkspaceFolder: 3 },
	window: { showInformationMessage: async (message: string, _options: unknown, ...items: { title: string }[]) => (prompts.push(message), pick(items)) },
	l10n: { t: (text: string, ...args: unknown[]) => args.length ? text.replace(/\{(\d+)\}/g, (_, i) => String(args[Number(i)])) : text },
	extensions: { getExtension: () => mdx, onDidChange: (changed: () => void) => (extensionsChanged = changed, disposable) },
	languages: { createLanguageStatusItem: () => ({ ...disposable }) },
	Disposable: { from: () => disposable },
}));
mock.module(`${microsoft}/client`, () => ({
	Client: class {
		clientOptions = options = { initializationOptions: {}, middleware: { workspace: {} } };
		constructor(_output: object, initialized: () => void) { running = initialized; }
		async start() { running(); }
		async setContentMapperContributions(contributions: unknown[]) { sent.push(contributions); }
	},
}));
mock.module(`${microsoft}/activeJsTsEditorTracker`, () => ({ ActiveJsTsEditorTracker: class {} }));
mock.module(`${microsoft}/commands`, () => ({ registerServerCommands: listener }));
mock.module(`${microsoft}/lspMiddleware`, () => ({ LspMiddlewareRegistry: class {} }));
mock.module(`${microsoft}/projectStatus`, () => ({ ProjectStatus: class { onLanguageServerInitialized() {} } }));
mock.module(`${microsoft}/util`, () => ({ contentMappersEnabled: () => true, jsTsLanguageModes: [] }));
mock.module(`${microsoft}/workspaceSymbolMiddleware`, () => ({ workspaceSymbolSendRequestMiddleware: {} }));
mock.module('./fileReferences', () => ({ registerFileReferences: listener }));
mock.module('./pasteImports', () => ({ registerPasteImports: listener }));
const { createClient } = await import('./client.ts');

test('tsrs gets the MDX mapper at each start and when MDX is switched, and runs mappers only where every folder is trusted', async () => {
	const start = async () => {
		await createClient({ path: 'tsrs', version: '7' }, { error() {} } as never, () => true, () => true, mdx => mdx ? ['mdx'] as never : []).start();
		return options.initializationOptions.runExternalCode;
	};

	expect(await start()).toBe(true);
	running();
	mdx = undefined;
	extensionsChanged();
	expect(sent).toEqual([['mdx'], ['mdx'], []]);

	untrusted.add('b');
	expect(await start()).toBe(false);
	untrusted.clear();
	workspace.isTrusted = false;
	expect(await start()).toBe(false);
});

test('updateImportsOnFileMove.enabled: prompt asks before updating imports on rename', async () => {
	let setting = 'prompt';
	await createClient({ path: 'tsrs', version: '7' }, { error() {} } as never, () => setting, () => true, () => []).start();
	const willRename = options.middleware.workspace.willRenameFiles!;
	const event = () => ({ files: [{ newUri: new Uri('/p/tsconfig/App.ts') }] });
	const next = mock(async (_event: unknown) => 'renamed');

	pick = items => items.find(item => item.title === 'No');
	expect(await willRename(event(), next)).toBeUndefined();
	expect(next).not.toHaveBeenCalled();
	expect(prompts.at(-1)).toContain('App.ts');

	pick = items => items.find(item => item.title === 'Never');
	expect(await willRename(event(), next)).toBeUndefined();
	expect(updated.at(-1)).toEqual(['updateImportsOnFileMove.enabled', 'never', 1]);

	updated.length = 0;
	pick = items => items.find(item => item.title === 'Yes');
	expect(await willRename(event(), next)).toBe('renamed');
	expect(next).toHaveBeenCalledTimes(1);
	expect(updated).toEqual([]);

	pick = items => items.find(item => item.title === 'Always');
	expect(await willRename(event(), next)).toBe('renamed');
	expect(updated.at(-1)).toEqual(['updateImportsOnFileMove.enabled', 'always', 1]);

	updated.length = 0;
	setting = 'always';
	expect(await willRename(event(), next)).toBe('renamed');
	expect(updated).toEqual([]);
	setting = 'never';
	expect(await willRename(event(), next)).toBeUndefined();
});

test('diagnostics restore the real path casing of a file on a case-insensitive file system', async () => {
	const root = mkdtempSync(join(tmpdir(), 'tsrs-case-'));
	try {
		const dir = join(root, 'CaseFolder', 'SubDir');
		mkdirSync(dir, { recursive: true });
		const real = join(dir, 'tsconfig.json');
		writeFileSync(real, '{}');
		await createClient({ path: 'tsrs', version: '7' }, { error() {} } as never, () => 'always', () => true, () => []).start();
		let seen: Uri | undefined;
		const reported = process.platform === 'darwin' ? real.toLowerCase() : real;
		options.middleware.handleDiagnostics!(new Uri(reported), [], uri => { seen = uri; });
		expect(seen?.fsPath).toBe(real);
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});
