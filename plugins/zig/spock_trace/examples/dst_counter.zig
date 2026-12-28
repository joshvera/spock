const std = @import("std");
const spock = @import("spock_trace");

pub fn main() void {
    const buggy = spock.hasWasiArg("--buggy");
    const env = spock.DstEnv.read(0, 20);
    var rng = spock.DstRng.init(env.seed);
    const em = spock.DstEmitter.stdout();
    var ctl = spock.DstCtl.open(null);

    var count: i64 = 0;
    const cap: i64 = 4;
    var state_buf: [64]u8 = undefined;

    em.emitInit("{\"count\":0}");

    for (0..env.steps) |i| {
        if (rng.boolean() and (buggy or count < cap)) {
            count += 1;
            const s = std.fmt.bufPrint(&state_buf, "{{\"count\":{d}}}", .{count}) catch unreachable;
            em.emitStepNoArgs("State::inc", s);
        } else if (count > 0) {
            count -= 1;
            const s = std.fmt.bufPrint(&state_buf, "{{\"count\":{d}}}", .{count}) catch unreachable;
            em.emitStepNoArgs("State::dec", s);
        } else {
            count += 1;
            const s = std.fmt.bufPrint(&state_buf, "{{\"count\":{d}}}", .{count}) catch unreachable;
            em.emitStepNoArgs("State::inc", s);
        }
        if (ctl.available and (i % 5 == 0)) {
            _ = ctl.timeAdvance(10);
        }
    }
}
