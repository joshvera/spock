# frozen_string_literal: true

require "open3"
require "rbconfig"

# Prove the normal runner sees the same positive test go green -> red -> green.
# Each subprocess and each callback owns a fresh implementation and recorder.
test = File.expand_path("test/warehouse_trace_test.rb", __dir__)
[["healthy", "0", 0], ["dropped-credit", "1", 1], ["repaired", "0", 0]].each do |label, fault, expected|
  command = [RbConfig.ruby, test]
  command += ["--name", "test_reserve_cancel_conforms"] if fault == "1"
  stdout, stderr, status = Open3.capture3({ "DROP_CREDIT" => fault }, *command)
  puts "=== #{label}: runner exit #{status.exitstatus} (expected #{expected}) ==="
  puts stdout
  warn stderr unless stderr.empty?
  unless status.exited? && status.exitstatus == expected
    abort "#{label}: wrong runner exit"
  end
  if fault == "1"
    unless stdout.include?("spock trace: diverges at line 3 (matched 2/3, exit 14)") &&
        stdout.include?("test_reserve_cancel_conforms") &&
        stdout.match?(/1 runs, \d+ assertions, 1 failures, 0 errors, 0 skips/)
      abort "fault must fail on CLI divergence, not an infrastructure error or skip"
    end
  elsif !stdout.match?(/5 runs, \d+ assertions, 0 failures, 0 errors, 0 skips/)
    abort "#{label}: not all tests ran"
  end
end
puts "Verified minitest exits 0 -> 1 -> 0."
