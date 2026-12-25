import React from 'react';
import {FolderOpen, X} from 'lucide-react';
import {useI18n} from './i18n';

export const formatSize = (bytes: number) => bytes < 1024 ? `${bytes} B` : bytes < 1024 ** 2
    ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 ** 2).toFixed(1)} MB`;

export function ErrorAlert({message, onClose}: { message: string; onClose: () => void }) {
    const {t} = useI18n();
    return <div className="alert error dismissible" role="alert">
        <span>{t(message)}</span>
        <button className="icon-btn alert-close" type="button" onClick={onClose}
                aria-label={t('dismissError')} title={t('dismissError')}><X size={15}/></button>
    </div>
}

export function Empty({text}: { text: string }) {
    const {t} = useI18n();
    return <div className="empty"><FolderOpen size={28}/><span>{t(text)}</span></div>
}

export function Title({title, subtitle, action}: { title: string; subtitle: string; action?: React.ReactNode }) {
    const {t} = useI18n();
    return <div className="page-title">
        <div><span className="eyebrow">{t('management')}</span><h1>{t(title)}</h1><p className="muted">{t(subtitle)}</p>
        </div>
        {action}</div>
}

export function Modal({title, onClose, children}: { title: string; onClose: () => void; children: React.ReactNode }) {
    const {t} = useI18n();
    return <div className="backdrop" onMouseDown={e => e.target === e.currentTarget && onClose()}>
        <div className="modal">
            <div className="modal-head"><h2>{t(title)}</h2>
                <button className="icon-btn" onClick={onClose}><X size={18}/></button>
            </div>
            {children}
        </div>
    </div>
}

export const Card = ({title, children, action}: { title: string; children: React.ReactNode; action?: React.ReactNode }) => {
    const {t} = useI18n();
    return <section className="panel">
        <div className="panel-head"><h2>{t(title)}</h2>{action}</div>
        {children}</section>;
};
