// Bundled at package time (package.ts::bundleClient) into the TypeScript extension's out/tsrs-client.js. The editor
// features are Microsoft's TypeScript 7 client, fetched at a pinned commit; tsrs.js decides when to start it.
import { existsSync, readdirSync } from 'node:fs';
import { basename } from 'node:path';
import * as vscode from 'vscode';
import { ActiveJsTsEditorTracker } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/activeJsTsEditorTracker';
import { Client } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/client';
import { registerServerCommands } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/commands';
import type { SerializedContentMapperContribution } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/contentMapperContributions';
import { LspMiddlewareRegistry } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/lspMiddleware';
import { ProjectStatus } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/projectStatus';
import type { TelemetryReporter } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/telemetryReporting';
import { contentMappersEnabled, jsTsLanguageModes } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/util';
import { workspaceSymbolSendRequestMiddleware } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/workspaceSymbolMiddleware';
import { registerFileReferences } from './fileReferences';
import { registerPasteImports } from './pasteImports';

const noTelemetry: TelemetryReporter = {
	sendTelemetryEvent() { },
	sendTelemetryErrorEvent() { },
	sendTelemetryEventUntyped() { },
	sendTelemetryErrorEventUntyped() { },
	dispose() { },
};

export function createClient(
	exe: { path: string; version: string },
	output: vscode.LogOutputChannel,
	updatesImportsOnMove: (newUri: vscode.Uri) => string,
	updatesImportsOnPaste: (document: vscode.TextDocument) => boolean,
	mdxContributions: (mdx: vscode.Extension<unknown> | undefined) => SerializedContentMapperContribution[],
) {
	const middleware = new LspMiddlewareRegistry((method, error) => output.error(`${method}: ${error}`), [workspaceSymbolSendRequestMiddleware]);
	const client = new Client(output, () => {
		projectStatus.onLanguageServerInitialized();
		registerMappers();
	}, noTelemetry, middleware);
	// Sent at every start, also after a crash: a new process knows no mappers.
	const registerMappers = () => client.setContentMapperContributions(mdxContributions(vscode.extensions.getExtension('unifiedjs.vscode-mdx')), [])
		.catch(error => output.error(`Cannot register the MDX content mapper: ${error}`));
	const options = client['clientOptions'];
	options.initializationOptions.enableTelemetry = false;
	options.middleware!.workspace!.willRenameFiles = async (event, next) => {
		const candidates = event.files.map(file => ({ file, setting: updatesImportsOnMove(file.newUri) }))
			.filter(({ setting }) => setting !== 'never');
		if (!candidates.length) return undefined;
		if (candidates.some(({ setting }) => setting === 'prompt')) {
			const no = { title: vscode.l10n.t('No'), isCloseAffordance: true };
			const yes = { title: vscode.l10n.t('Yes') };
			const always = { title: vscode.l10n.t('Always') };
			const never = { title: vscode.l10n.t('Never') };
			const response = await vscode.window.showInformationMessage(
				candidates.length === 1
					? vscode.l10n.t("Update imports for '{0}'?", basename(candidates[0].file.newUri.fsPath))
					: vscode.l10n.t('Update imports for the following {0} files?', candidates.length),
				{ modal: true }, no, yes, always, never);
			if (response === always || response === never) {
				const config = vscode.workspace.getConfiguration('js/ts');
				void config.update('updateImportsOnFileMove.enabled', response === always ? 'always' : 'never',
					configTargetScope(config, 'updateImportsOnFileMove.enabled'));
			}
			if (response !== yes && response !== always) return undefined;
		}
		return next({ ...event, files: candidates.map(({ file }) => file) });
	};
	// tsrs publishes tsconfig diagnostics under a lower-cased path on macOS, which does not match an open document in a
	// folder with capitals. Restore the real path casing without resolving symlinks.
	options.middleware!.handleDiagnostics = (uri, diagnostics, next) => next(canonicalFileUri(uri), diagnostics);
	// Content mappers run code a folder's tsconfig names, and a window stays trusted when an untrusted folder joins it.
	// Client.start assigns this option, and vscode-languageclient reads it again when it restarts a crashed server.
	const trustedFolders = new Set<string>();
	Object.defineProperty(options.initializationOptions, 'runExternalCode', {
		enumerable: true,
		get: () => contentMappersEnabled() && vscode.workspace.isTrusted && (vscode.workspace.workspaceFolders ?? []).every(folder => trustedFolders.has(folder.uri.toString())),
		set() { },
	});
	const findTrusted = (folders: readonly vscode.WorkspaceFolder[]) => Promise.all(folders.map(async ({ uri }) => {
		const trusted = await vscode.workspace.isResourceTrusted(uri).then(answer => answer === true, () => false);
		if (trusted) trustedFolders.add(uri.toString());
	}));

	let disposed = false;
	let starting: Promise<void> | undefined;
	const server = async () => {
		await starting;
		return client['client']!;
	};

	const editorTracker = new ActiveJsTsEditorTracker();
	const projectStatus = new ProjectStatus(client, editorTracker);
	const features = vscode.Disposable.from(editorTracker, projectStatus, registerServerCommands(output), showVersion(exe.version),
		registerFileReferences(server), registerPasteImports(client['documentSelector'], server, output, updatesImportsOnPaste),
		// MDX can be enabled or disabled while tsrs runs.
		vscode.extensions.onDidChange(registerMappers),
		vscode.workspace.onDidChangeWorkspaceFolders(({ added, removed }) => {
			for (const folder of removed) trustedFolders.delete(folder.uri.toString());
			void findTrusted(added);
		}));

	async function start() {
		await findTrusted(vscode.workspace.workspaceFolders ?? []);
		if (!disposed) await client.start(exe);
	}

	return {
		start: () => starting = start(),
		getProjectInfo: (uri: string, token: vscode.CancellationToken) => client.getProjectInfo(uri, token),
		async dispose() {
			disposed = true;
			features.dispose();
			// vscode-languageclient 11 throws when it is stopped while it starts.
			if (!client.isInitialized) await starting?.catch(() => { });
			await client.dispose();
		},
	};
}

function configTargetScope(config: vscode.WorkspaceConfiguration, name: string) {
	const inspected = config.inspect(name);
	if (inspected?.workspaceFolderValue) return vscode.ConfigurationTarget.WorkspaceFolder;
	if (inspected?.workspaceValue) return vscode.ConfigurationTarget.Workspace;
	return vscode.ConfigurationTarget.Global;
}

function canonicalFileUri(uri: vscode.Uri) {
	if (process.platform !== 'darwin' || uri.scheme !== 'file' || !existsSync(uri.fsPath)) return uri;
	let current = '/';
	for (const part of uri.fsPath.split('/')) {
		if (!part) continue;
		const match = readdirSync(current).find(entry => entry.toLowerCase() === part.toLowerCase());
		if (match === undefined) return uri;
		current = current === '/' ? `/${match}` : `${current}/${match}`;
	}
	return current === uri.fsPath ? uri : uri.with({ path: current });
}

function showVersion(version: string) {
	const item = vscode.languages.createLanguageStatusItem('typescript.version', jsTsLanguageModes);
	item.name = 'TypeScript Version';
	item.text = version;
	item.detail = 'TypeScript version (tsrs)';
	item.command = { command: 'typescript.openTsServerLog', title: 'Open Log' };
	return item;
}
