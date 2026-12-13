/** Device keys on the phone page (docs/remote-transport.md "Device identity"): it claims its pairing under the id of a device key it
 *  makes and keeps with the pairing, presents that key and signs its hello with it where the PC offers device keys, and refuses a
 *  challenge without the offer once its PC made one. Off in 1.5.6, as the PC core's `DEVICE_KEYS`
 *  (`native/core/crates/mixdog-remote/src/lib.rs`): the page claims, pairs and connects as 1.5.5 did. A page context takes it
 *  (`RemoteShimState.deviceKeys`); only the tests of that code turn it on. */
export const RELAY_DEVICE_KEYS: boolean = false;
