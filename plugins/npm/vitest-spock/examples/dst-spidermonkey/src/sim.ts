import { runSyncOutboxDst } from "./harness.js";

runSyncOutboxDst({ buggyAllowConcurrentFlush: false });
