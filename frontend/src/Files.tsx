import React, {useEffect, useMemo, useState} from 'react';
import {FolderSync, Plus, Trash2, Undo2, Upload, X} from 'lucide-react';
import {api, BuildFile, ConfigurationFiles, ImportReport, json, StoredFile} from './api';
import {useI18n} from './i18n';
import {Card, Empty, ErrorAlert, Modal, Title} from './ui';

const formatSize = (bytes: number) => bytes < 1024 ? `${bytes} B` : bytes < 1024 ** 2
    ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 ** 2).toFixed(1)} MB`;

const FOLDERS: Record<string, string> = {jar: 'mods', zip: 'resourcepacks'};

/** Файлы из `import/` помнят свою подпапку, остальным место подсказывает расширение. */
const defaultPath = (name: string) => {
    if (name.includes('/')) return name;
    const folder = FOLDERS[name.split('.').pop()?.toLowerCase() || ''];
    return folder ? `${folder}/${name}` : name;
};

const matches = (query: string, ...values: string[]) =>
    values.some(value => value.toLowerCase().includes(query.trim().toLowerCase()));

export function FilesPage({canUpload, canDelete}: { canUpload: boolean; canDelete: boolean }) {
    const {t} = useI18n();
    const [files, setFiles] = useState<StoredFile[]>([]);
    const [query, setQuery] = useState('');
    const [busy, setBusy] = useState('');
    const [notice, setNotice] = useState('');
    const [report, setReport] = useState<ImportReport | null>(null);
    const [error, setError] = useState('');
    const load = () => api<StoredFile[]>('/api/v1/files').then(setFiles);
    const run = async (label: string, action: () => Promise<void>) => {
        setBusy(label);
        setError('');
        setNotice('');
        setReport(null);
        try {
            await action();
        } catch (e) {
            setError((e as Error).message);
        }
        // Часть файлов могла загрузиться и до ошибки.
        await load().catch(e => setError(e.message));
        setBusy('');
    };
    useEffect(() => {
        void load().catch(e => setError(e.message));
    }, []);
    const upload = (selected: File[]) => run('uploading', async () => {
        const known = new Set(files.map(f => f.sha256));
        let added = 0;
        for (const [index, file] of selected.entries()) {
            setBusy(`${t('uploading')} ${index + 1}/${selected.length}: ${file.name}`);
            const stored = await api<StoredFile>(`/api/v1/files?name=${encodeURIComponent(file.name)}`, {
                method: 'POST', body: file, headers: {'Content-Type': 'application/octet-stream'}
            }).catch(e => {
                throw new Error(`${file.name}: ${t((e as Error).message)}`);
            });
            if (!known.has(stored.sha256)) added++;
            known.add(stored.sha256);
        }
        setNotice(`${t('filesAdded')}: ${added}. ${t('filesAlreadyStored')}: ${selected.length - added}.`);
    });
    const scan = () => run('scanning', async () =>
        setReport(await api<ImportReport>('/api/v1/files/import', {method: 'POST'})));
    const remove = (file: StoredFile) => {
        if (!window.confirm(`${t('deleteFileConfirm')} ${file.name}`)) return;
        void run('deleting', () => api(`/api/v1/files/${file.sha256}`, {method: 'DELETE'}));
    };
    const visible = files.filter(f => matches(query, f.name, f.sha256));
    return <><Title title="storage" subtitle="storageSubtitle" action={canUpload ? <div className="modal-actions">
        <button className="secondary" disabled={!!busy} onClick={scan}><FolderSync size={15}/>{t('scanImport')}</button>
        <label className={`primary small file-upload ${busy ? 'disabled' : ''}`}><Upload size={15}/>{t('uploadFiles')}
            <input type="file" multiple disabled={!!busy} onChange={e => {
                const selected = [...(e.target.files || [])];
                e.target.value = '';
                if (selected.length) void upload(selected);
            }}/></label>
    </div> : undefined}/>
        {error && <ErrorAlert message={error} onClose={() => setError('')}/>}
        {busy && <div className="alert info">{t(busy)}</div>}
        {notice && <div className="alert success">{notice}</div>}
        {report && <div className={`alert ${report.failed.length ? 'error' : 'success'}`}>
            {t('filesAdded')}: {report.added.length}. {t('filesAlreadyStored')}: {report.duplicates.length}.
            {report.skipped.length > 0 && <div>{t('filesStillCopying')}: {report.skipped.join(', ')}</div>}
            {report.failed.map(f => <div key={f.path}>{f.path}: {f.error}</div>)}
        </div>}
        <Card title={`${files.length} ${t('files')}`}
              action={<input className="search" value={query} onChange={e => setQuery(e.target.value)}
                             placeholder={t('searchFiles')} aria-label={t('searchFiles')}/>}>
            <div className="table-wrap">
                <table>
                    <thead>
                    <tr>
                        <th>{t('name')}</th>
                        <th>{t('size')}</th>
                        <th>SHA-256</th>
                        <th>{t('usedIn')}</th>
                        <th/>
                    </tr>
                    </thead>
                    <tbody>{visible.map(file => <tr key={file.sha256}>
                        <td><strong>{file.name}</strong></td>
                        <td>{formatSize(file.size)}</td>
                        <td><code title={file.sha256}>{file.sha256.slice(0, 12)}</code></td>
                        <td>{file.usage_count || t('notUsed')}</td>
                        <td>{canDelete && <button className="icon-btn danger" disabled={!!busy || file.usage_count > 0}
                                                  title={t(file.usage_count ? 'fileInUse' : 'delete')}
                                                  aria-label={`${t('delete')} ${file.name}`}
                                                  onClick={() => remove(file)}><Trash2 size={15}/></button>}</td>
                    </tr>)}</tbody>
                </table>
                {!visible.length && <Empty text={files.length ? 'nothingFound' : 'noFilesYet'}/>}</div>
        </Card></>;
}

type Row = BuildFile & { origin: 'shared' | 'added' | 'replaced' | 'excluded' };
const ORIGIN_COLORS = {shared: 'gray', added: 'green', replaced: 'green', excluded: 'red'} as const;

const mergeRows = ({shared, overrides}: ConfigurationFiles): Row[] => {
    const key = (file: BuildFile) => file.path.toLowerCase();
    const own = new Map(overrides.map(file => [key(file), file]));
    const sharedKeys = new Set(shared.map(key));
    return [
        ...shared.filter(file => !own.has(key(file))).map(file => ({...file, origin: 'shared' as const})),
        ...overrides.map(file => ({
            ...file, origin: !file.file ? 'excluded' as const : sharedKeys.has(key(file)) ? 'replaced' as const : 'added' as const
        }))
    ].sort((a, b) => a.path.localeCompare(b.path));
};

/** Состав сборки: общий список инстанса или отличия одной конфигурации. */
export function BuildFiles({kind, id, canPick}: { kind: 'instance' | 'configuration'; id: string; canPick: boolean }) {
    const {t} = useI18n();
    const url = `/api/v1/${kind}/${id}/files`;
    const [rows, setRows] = useState<Row[]>([]);
    const [picking, setPicking] = useState(false);
    const [error, setError] = useState('');
    const load = () => (kind === 'instance'
        ? api<BuildFile[]>(url).then(files => files.map(file => ({...file, origin: 'shared' as const})))
        : api<ConfigurationFiles>(url).then(mergeRows)).then(setRows);
    useEffect(() => {
        void load().catch(e => setError(e.message));
    }, [url]);
    const change = async (request: Promise<unknown>) => {
        setError('');
        try {
            await request;
            await load();
        } catch (e) {
            setError((e as Error).message);
        }
    };
    const set = (files: { path: string; sha256: string | null; required: boolean }[]) =>
        api(url, json({files}, 'PUT'));
    const reset = (path: string) => change(api(`${url}?path=${encodeURIComponent(path)}`, {method: 'DELETE'}));
    return <Card title={kind === 'instance' ? 'sharedFiles' : 'configurationFiles'} action={canPick ?
        <button className="primary small" onClick={() => setPicking(true)}><Plus size={15}/>{t('addFiles')}
        </button> : undefined}>
        <p className="muted card-note">{t(kind === 'instance' ? 'sharedFilesHint' : 'configurationFilesHint')}</p>
        {error && <ErrorAlert message={error} onClose={() => setError('')}/>}
        <div className="table-wrap">
            <table>
                <thead>
                <tr>
                    <th>{t('path')}</th>
                    <th>{t('size')}</th>
                    <th>{t('requiredFile')}</th>
                    {kind === 'configuration' && <th>{t('origin')}</th>}
                    <th/>
                </tr>
                </thead>
                <tbody>{rows.map(row => <tr key={row.path} className={row.file ? '' : 'excluded'}>
                    <td><code>{row.path}</code></td>
                    <td>{row.file ? formatSize(row.file.size) : '—'}</td>
                    <td>{row.file && <input type="checkbox" checked={row.required}
                                            disabled={kind === 'configuration' && row.origin === 'shared'}
                                            aria-label={`${t('requiredFile')}: ${row.path}`}
                                            onChange={e => void change(set([{
                                                path: row.path, sha256: row.file!.sha256, required: e.target.checked
                                            }]))}/>}</td>
                    {kind === 'configuration' &&
                        <td><span className={`pill ${ORIGIN_COLORS[row.origin]}`}>{t(`origin_${row.origin}`)}</span></td>}
                    <td>{kind === 'configuration' && row.origin === 'shared' ?
                        <button className="text-btn danger" onClick={() => void change(set([{
                            path: row.path, sha256: null, required: row.required
                        }]))}><X size={13}/>{t('exclude')}</button> :
                        <button className="text-btn danger" onClick={() => void reset(row.path)}>
                            {row.origin === 'excluded' || row.origin === 'replaced'
                                ? <><Undo2 size={13}/>{t('restoreShared')}</>
                                : <><Trash2 size={13}/>{t('removeFromBuild')}</>}</button>}</td>
                </tr>)}</tbody>
            </table>
            {!rows.length && <Empty text="noFilesInBuild"/>}</div>
        {picking && <FilePicker taken={rows} onClose={() => setPicking(false)} onAdd={async files => {
            await set(files);
            setPicking(false);
            await load();
        }}/>}
    </Card>;
}

function FilePicker({taken, onClose, onAdd}: {
    taken: Row[];
    onClose: () => void;
    onAdd: (files: { path: string; sha256: string; required: boolean }[]) => Promise<void>
}) {
    const {t} = useI18n();
    const [files, setFiles] = useState<StoredFile[]>([]);
    const [query, setQuery] = useState('');
    const [picked, setPicked] = useState<Record<string, string>>({});
    const [required, setRequired] = useState(true);
    const [error, setError] = useState('');
    useEffect(() => {
        api<StoredFile[]>('/api/v1/files').then(setFiles).catch(e => setError(e.message));
    }, []);
    const takenPaths = useMemo(() => new Set(taken.map(row => row.path.toLowerCase())), [taken]);
    const paths = Object.values(picked).map(path => path.toLowerCase());
    const repeated = new Set(paths.filter((path, index) => paths.indexOf(path) !== index));
    const toggle = (file: StoredFile) => setPicked(({[file.sha256]: current, ...rest}) =>
        current === undefined ? {...rest, [file.sha256]: defaultPath(file.name)} : rest);
    return <Modal title="addFiles" onClose={onClose}>
        <form onSubmit={async e => {
            e.preventDefault();
            setError('');
            try {
                await onAdd(Object.entries(picked).map(([sha256, path]) => ({path, sha256, required})));
            } catch (e) {
                setError((e as Error).message);
            }
        }}>
            {error && <ErrorAlert message={error} onClose={() => setError('')}/>}
            <input value={query} onChange={e => setQuery(e.target.value)} placeholder={t('searchFiles')}
                   aria-label={t('searchFiles')}/>
            <div className="file-picker">{files.filter(f => f.sha256 in picked || matches(query, f.name)).map(file => {
                const path = picked[file.sha256];
                return <div key={file.sha256}>
                    <label className="check"><input type="checkbox" checked={path !== undefined}
                                                    onChange={() => toggle(file)}/>
                        <span>{file.name} <small className="muted">{formatSize(file.size)} · {file.sha256.slice(0, 8)}</small></span></label>
                    {path !== undefined && <><input value={path} required aria-label={`${t('path')}: ${file.name}`}
                                                    onChange={e => setPicked({...picked, [file.sha256]: e.target.value})}/>
                        {repeated.has(path.toLowerCase()) ? <small className="danger">{t('pathRepeated')}</small>
                            : takenPaths.has(path.toLowerCase()) &&
                            <small className="muted">{t('pathWillBeReplaced')}</small>}</>}
                </div>;
            })}{!files.length && <Empty text="noFilesYet"/>}</div>
            <label className="check"><input type="checkbox" checked={required}
                                            onChange={e => setRequired(e.target.checked)}/> {t('requiredFile')}</label>
            <div className="modal-actions">
                <button type="button" className="secondary" onClick={onClose}>{t('cancel')}</button>
                <button className="primary" disabled={!paths.length || repeated.size > 0}>
                    {t('add')}{paths.length > 0 && ` (${paths.length})`}</button>
            </div>
        </form>
    </Modal>;
}
