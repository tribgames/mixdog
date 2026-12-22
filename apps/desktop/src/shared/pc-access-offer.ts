import pcAccess from '../../../../src/runtime/shared/pc-access.json';

/** Whether PC access may be installed on a PC that has none. An existing
 *  installation is not affected. The core (`pc_access_first_install`) reads the
 *  same asset. */
export const PC_ACCESS_FIRST_INSTALL: boolean = pcAccess.firstInstall;
