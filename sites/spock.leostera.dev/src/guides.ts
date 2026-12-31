/**
 * Progressive-disclosure Markdown guides served directly from the repository's docs/ directory.
 */
import bugHunting from '../../../docs/bug_hunting.md?raw';
import daemon from '../../../docs/daemon.md?raw';
import migrateFromQuint from '../../../docs/migrate_from_quint.md?raw';
import migrateFromTla from '../../../docs/migrate_from_tla.md?raw';
import migration from '../../../docs/migration.md?raw';
import syntax from '../../../docs/syntax.md?raw';
import { INSTALL_GUIDE_PATH, onboarding } from './onboarding.ts';

export interface GuideEntry {
  readonly path: `/${string}.md`;
  readonly filename: `${string}.md`;
  readonly body: string;
}

export const SIBLING_GUIDES = [
  { path: '/syntax.md', filename: 'syntax.md', body: syntax },
  { path: '/migrate_from_tla.md', filename: 'migrate_from_tla.md', body: migrateFromTla },
  { path: '/migrate_from_quint.md', filename: 'migrate_from_quint.md', body: migrateFromQuint },
  { path: '/daemon.md', filename: 'daemon.md', body: daemon },
  { path: '/bug_hunting.md', filename: 'bug_hunting.md', body: bugHunting },
  { path: '/migration.md', filename: 'migration.md', body: migration },
] as const satisfies readonly GuideEntry[];

export const GUIDES: readonly GuideEntry[] = [
  { path: INSTALL_GUIDE_PATH, filename: 'install.md', body: onboarding },
  ...SIBLING_GUIDES,
];

export const GUIDE_PATHS = GUIDES.map((guide) => guide.path);
