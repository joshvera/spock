const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});

    const mod = b.addModule("spock_trace", .{
        .root_source_file = b.path("src/root.zig"),
        .target = target,
        .optimize = optimize,
    });

    const mod_tests = b.addTest(.{
        .root_module = mod,
    });
    const run_mod_tests = b.addRunArtifact(mod_tests);
    const test_step = b.step("test", "Run spock_trace unit tests");
    test_step.dependOn(&run_mod_tests.step);

    // Optional WASI DST example (`zig build wasi-example`)
    const wasi_target = b.resolveTargetQuery(.{
        .cpu_arch = .wasm32,
        .os_tag = .wasi,
    });
    const wasi_mod = b.createModule(.{
        .root_source_file = b.path("src/root.zig"),
        .target = wasi_target,
        .optimize = .ReleaseSmall,
    });
    const example_exe = b.addExecutable(.{
        .name = "dst_counter",
        .root_module = b.createModule(.{
            .root_source_file = b.path("examples/dst_counter.zig"),
            .target = wasi_target,
            .optimize = .ReleaseSmall,
            .imports = &.{
                .{ .name = "spock_trace", .module = wasi_mod },
            },
        }),
    });
    const install_example = b.addInstallArtifact(example_exe, .{
        .dest_dir = .{ .override = .{ .custom = "../examples/build" } },
    });
    const wasi_step = b.step("wasi-example", "Compile examples/dst_counter.zig to wasm32-wasi");
    wasi_step.dependOn(&install_example.step);
}
