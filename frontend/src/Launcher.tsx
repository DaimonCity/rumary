import React, {useEffect, useState} from 'react';
import {Download, Trash2} from 'lucide-react';
import {api, LauncherRelease} from './api';
import {useI18n} from './i18n';
import {Card, Empty, ErrorAlert, formatSize, Title} from './ui';

const SYSTEMS: Record<string, string> = {windows: 'Windows', linux: 'Linux', macos: 'macOS'};
const platformName = (platform: string) => {
    const [system, arch] = platform.split('-');
    const name = SYSTEMS[system] || system;
    return arch === 'x86_64' ? name : `${name} (${arch === 'aarch64' ? 'ARM' : arch})`;
};

const currentSystem = () => {
    const agent = navigator.userAgent;
    return /Windows/.test(agent) ? 'windows' : /Mac OS X/.test(agent) ? 'macos'
        : /Linux/.test(agent) && !/Android/.test(agent) ? 'linux' : '';
};

const loadReleases = () => api<LauncherRelease[]>('/api/v1/launcher/releases');

/** Сервер отдаёт новые версии первыми. */
const latestByPlatform = (releases: LauncherRelease[]) => {
    const own = (release: LauncherRelease) => release.platform.startsWith(`${currentSystem()}-`);
    return releases
        .filter((release, index) => releases.findIndex(other => other.platform === release.platform) === index)
        .sort((a, b) => Number(own(b)) - Number(own(a)) || a.platform.localeCompare(b.platform));
};

function Links({releases}: { releases: LauncherRelease[] }) {
    return <div className="launcher-links">{latestByPlatform(releases).map((release, index) =>
        <a key={release.platform} className={index ? 'secondary' : 'primary small'} href={release.url} download>
            <Download size={15}/>{platformName(release.platform)} {release.version}</a>)}</div>;
}

/** На странице входа: без выпусков и при ошибке ничего не показывает. */
export function LauncherDownload() {
    const {t} = useI18n();
    const [releases, setReleases] = useState<LauncherRelease[]>([]);
    useEffect(() => {
        void loadReleases().then(setReleases).catch(() => undefined);
    }, []);
    return releases.length ? <section className="launcher-download">
        <span className="muted">{t('downloadLauncher')}</span><Links releases={releases}/></section> : null;
}

export function LauncherPage({canDelete}: { canDelete: boolean }) {
    const {t} = useI18n();
    const [releases, setReleases] = useState<LauncherRelease[] | null>(null);
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState('');
    const load = () => loadReleases().then(setReleases);
    useEffect(() => {
        void load().catch(e => setError(e.message));
    }, []);
    const remove = async (release: LauncherRelease) => {
        if (!window.confirm(`${t('deleteReleaseConfirm')} ${platformName(release.platform)} ${release.version}`)) return;
        setBusy(true);
        setError('');
        try {
            await api(release.url, {method: 'DELETE'});
            await load();
        } catch (e) {
            setError((e as Error).message);
        }
        setBusy(false);
    };
    return <><Title title="launcher" subtitle="launcherSubtitle"/>
        {error && <ErrorAlert message={error} onClose={() => setError('')}/>}
        {releases && !releases.length && <Card title="downloadLauncher"><Empty text="noReleasesYet"/></Card>}
        {!!releases?.length && <>
            <Card title="downloadLauncher"><Links releases={releases}/></Card>
            <Card title="allReleases">
                <div className="table-wrap">
                    <table>
                        <thead>
                        <tr>
                            <th>{t('version')}</th>
                            <th>{t('system')}</th>
                            <th>{t('size')}</th>
                            <th>SHA-256</th>
                            <th>{t('released')}</th>
                            <th/>
                        </tr>
                        </thead>
                        <tbody>{releases.map(release => <tr key={release.url}>
                            <td><a href={release.url} download>{release.version}</a></td>
                            <td>{platformName(release.platform)}</td>
                            <td>{formatSize(release.size)}</td>
                            <td><code title={release.sha256}>{release.sha256.slice(0, 12)}</code></td>
                            <td>{new Date(release.created_at).toLocaleDateString()}</td>
                            <td>{canDelete && <button className="icon-btn danger" disabled={busy} title={t('delete')}
                                                      aria-label={`${t('delete')} ${release.platform} ${release.version}`}
                                                      onClick={() => void remove(release)}><Trash2 size={15}/></button>}</td>
                        </tr>)}</tbody>
                    </table>
                </div>
            </Card></>}</>;
}
