import * as vscode from 'vscode';
import { AdapterNode, TestNode, affectedCount, buildTree, statusText, warnings } from './model';
import { CliOptions, UNCERTAIN_EXIT, describeFailure, exec, explainArgs, runArgs, selectArgs } from './cli';
import { Selection, parseSelection } from './selection';

type Node = AdapterNode | TestNode;

class AffectedProvider implements vscode.TreeDataProvider<Node> {
  private readonly emitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.emitter.event;
  nodes: AdapterNode[] = [];

  set(nodes: AdapterNode[]): void {
    this.nodes = nodes;
    this.emitter.fire();
  }

  getTreeItem(n: Node): vscode.TreeItem {
    if (n.kind === 'adapter') {
      const item = new vscode.TreeItem(n.label, vscode.TreeItemCollapsibleState.Expanded);
      item.description = n.description;
      item.contextValue = 'adapter';
      if (n.full !== null) item.iconPath = new vscode.ThemeIcon('warning');
      return item;
    }
    const item = new vscode.TreeItem(n.test, vscode.TreeItemCollapsibleState.None);
    item.description = n.description;
    item.tooltip = n.tooltip;
    item.contextValue = 'test';
    item.command = { command: 'trimtest.openTest', title: 'Open', arguments: [n] };
    return item;
  }

  getChildren(n?: Node): Node[] {
    if (!n) return this.nodes;
    return n.kind === 'adapter' ? n.children : [];
  }
}

export function activate(ctx: vscode.ExtensionContext): void {
  const out = vscode.window.createOutputChannel('trimtest');
  const provider = new AffectedProvider();
  const tree = vscode.window.createTreeView('trimtest.affected', { treeDataProvider: provider });
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  const warn = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 49);
  status.command = 'trimtest.refresh';
  warn.command = 'trimtest.refresh';
  warn.backgroundColor = new vscode.ThemeColor('statusBarItem.warningBackground');
  let last: Selection | undefined;
  let timer: NodeJS.Timeout | undefined;
  let busy = false;

  const root = (): string | undefined => vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  const opts = (r: string): CliOptions => {
    const c = vscode.workspace.getConfiguration('trimtest');
    return {
      binary: c.get<string>('binaryPath', 'trimtest') || 'trimtest',
      root: r,
      baseRef: c.get<string>('baseRef', ''),
      tier: c.get<string>('tier', 'auto'),
    };
  };

  const showError = (msg: string): void => {
    provider.set([]);
    tree.message = msg;
    status.text = '$(warning) trimtest: error';
    status.tooltip = msg;
    status.show();
    warn.hide();
  };

  async function refresh(): Promise<Selection | undefined> {
    const r = root();
    if (!r) return undefined;
    const o = opts(r);
    status.text = '$(sync~spin) trimtest';
    status.show();
    const res = await exec(o.binary, selectArgs(o), r, 120_000);
    out.appendLine(`$ ${o.binary} ${selectArgs(o).join(' ')} (exit ${res.code})`);
    if (res.stderr) out.appendLine(res.stderr);
    const fail = describeFailure(res, o.binary);
    if (fail) {
      showError(fail);
      return undefined;
    }
    let sel: Selection;
    try {
      sel = parseSelection(res.stdout);
    } catch (e) {
      showError(`${(e as Error).message} (exit ${res.code}). See the trimtest output channel.`);
      return undefined;
    }
    last = sel;
    const nodes = buildTree(sel);
    provider.set(nodes);
    tree.message = nodes.length === 0 ? 'No tests affected by the current changes.' : undefined;
    const st = statusText(sel);
    status.text = `$(beaker) ${st.text}`;
    status.tooltip = st.tooltip;
    status.show();
    const w = warnings(sel);
    if (res.code === UNCERTAIN_EXIT && w.length === 0) w.push('Selection is uncertain');
    if (w.length > 0) {
      warn.text = '$(warning) trimtest runs more';
      warn.tooltip = new vscode.MarkdownString(w.map((x) => `- ${x}`).join('\n'));
      warn.show();
    } else {
      warn.hide();
    }
    return sel;
  }

  async function runAffected(): Promise<void> {
    const r = root();
    if (!r || busy) return;
    busy = true;
    try {
      const o = opts(r);
      const res = await exec(o.binary, runArgs(o), r);
      out.appendLine(`$ ${o.binary} ${runArgs(o).join(' ')} (exit ${res.code})`);
      out.append(res.stdout);
      out.appendLine(res.stderr);
      const fail = describeFailure(res, o.binary);
      if (fail) {
        void vscode.window.showErrorMessage(fail);
      } else if (res.code === 0) {
        vscode.window.setStatusBarMessage('trimtest: tests passed', 4000);
      } else if (res.code === UNCERTAIN_EXIT) {
        void vscode.window
          .showWarningMessage('trimtest could not trace every change; run the full suite (trimtest run --full) to be safe.', 'Show output')
          .then((p) => p && out.show(true));
      } else {
        void vscode.window.showErrorMessage('trimtest: tests failed.', 'Show output').then((p) => p && out.show(true));
      }
    } finally {
      busy = false;
    }
    await refresh();
  }

  ctx.subscriptions.push(
    out,
    tree,
    status,
    warn,
    vscode.commands.registerCommand('trimtest.refresh', () => refresh()),
    vscode.commands.registerCommand('trimtest.runAffected', () => runAffected()),
    vscode.commands.registerCommand('trimtest.openTest', (n: TestNode) => {
      const r = root();
      if (r) void vscode.window.showTextDocument(vscode.Uri.joinPath(vscode.Uri.file(r), n.test));
    }),
    vscode.commands.registerCommand('trimtest.explain', async (n?: TestNode) => {
      const r = root();
      if (!r) return;
      const known = last ? last.adapters.flatMap((a) => a.selected.map((s) => s.test)) : [];
      const test =
        n?.test ??
        (known.length > 0
          ? await vscode.window.showQuickPick(known, { placeHolder: 'Test to explain' })
          : await vscode.window.showInputBox({ prompt: 'Test or source file to explain' }));
      if (!test) return;
      const o = opts(r);
      const res = await exec(o.binary, explainArgs(o, test), r, 60_000);
      const fail = describeFailure(res, o.binary);
      out.appendLine(`$ ${o.binary} ${explainArgs(o, test).join(' ')} (exit ${res.code})`);
      out.appendLine(fail ?? (res.stdout || res.stderr));
      out.show(true);
    }),
    vscode.workspace.onDidSaveTextDocument(() => {
      const c = vscode.workspace.getConfiguration('trimtest');
      if (!c.get<boolean>('runOnSave', false)) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(
        () =>
          void refresh().then(async (s) => {
            if (s && affectedCount(s) > 0) await runAffected();
          }),
        Math.max(0, c.get<number>('runOnSaveDebounceMs', 1000)),
      );
    }),
    { dispose: () => timer && clearTimeout(timer) },
  );
  void refresh();
}

export function deactivate(): void {}
