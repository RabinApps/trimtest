Gem::Specification.new do |s|
  s.name = "acme_engine"
  s.version = "0.1.0"
  s.summary = "A mountable engine with a dummy app"
  s.authors = ["bench"]
  s.files = Dir["lib/**/*", "app/**/*", "config/**/*"]
  s.add_dependency "railties", "~> 6.1.7"
  s.add_dependency "actionpack", "~> 6.1.7"
end
