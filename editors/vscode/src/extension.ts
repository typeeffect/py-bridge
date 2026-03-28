import * as vscode from 'vscode';
import { LanguageClient, LanguageClientOptions, ServerOptions } from 'vscode-languageclient/node';

let client: LanguageClient;

export function activate(context: vscode.ExtensionContext) {
    const config = vscode.workspace.getConfiguration('dx.lsp');
    const serverPath = config.get<string>('path', 'dx-lsp');

    const serverOptions: ServerOptions = {
        command: serverPath,
        args: [],
    };

    const clientOptions: LanguageClientOptions = {
        documentSelector: [
            { scheme: 'file', language: 'dx' },
            { scheme: 'file', pattern: '**/*.dx.py' },
        ],
        synchronize: {
            fileEvents: vscode.workspace.createFileSystemWatcher('**/*.dx.py'),
        },
    };

    client = new LanguageClient('dx', 'dx Language Server', serverOptions, clientOptions);
    client.start();

    // Status bar item
    const statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
    statusBar.text = '$(symbol-type-parameter) dx';
    statusBar.tooltip = 'dx Language Server';
    statusBar.show();
    context.subscriptions.push(statusBar);
}

export function deactivate(): Thenable<void> | undefined {
    return client?.stop();
}
