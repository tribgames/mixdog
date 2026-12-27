import { connectorById } from '../../shared/core-src/runtime/shared/connector-catalog.mjs';
import { t } from '../i18n';
import { BUILT_IN_FEATURES } from '../settings/built-in-feature-registry';

export const featureOf = (id: string) => BUILT_IN_FEATURES.find((feature) => feature.id === id);
export const extensionName = (id: string) => t(featureOf(id)?.title ?? id);
export const connectorName = (id: string) => connectorById(id)?.name ?? id;
