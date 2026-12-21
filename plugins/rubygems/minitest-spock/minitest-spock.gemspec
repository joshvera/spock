# frozen_string_literal: true

require_relative "lib/minitest/spock/version"

Gem::Specification.new do |spec|
  spec.name = "minitest-spock"
  spec.version = Minitest::Spock::VERSION
  spec.authors = ["Leandro Ostera"]
  spec.summary = "Minitest adapter for spock-trace (`assert_spock`, `expect_spock`, `assert_conforms_to_spec`)"
  spec.description = "Verify Ruby execution traces against Spock specs inside Minitest with strict coverage defaults, stdlib Logger, and ActiveSupport::Notifications integration."
  spec.homepage = "https://github.com/leostera/spock"
  spec.license = "MIT"
  spec.required_ruby_version = ">= 2.6.0"

  spec.metadata["homepage_uri"] = spec.homepage
  spec.metadata["source_code_uri"] = "https://github.com/leostera/spock/tree/main/plugins/rubygems/minitest-spock"
  spec.metadata["bug_tracker_uri"] = "https://github.com/leostera/spock/issues"

  spec.files = Dir["lib/**/*.rb", "README.md", "LICENSE"]
  spec.require_paths = ["lib"]

  spec.add_runtime_dependency "minitest", ">= 5.0", "< 7.0"
  spec.add_runtime_dependency "spock-trace", "~> 0.17"
end
