class Rein < Formula
  desc "Small language for agent decision processes"
  homepage "https://rein-lang.com"
  url "https://github.com/rein-lang/rein/archive/refs/tags/v0.1.7.tar.gz"
  sha256 "790e999aaf866254169554c62320795d5b94b5116ecb732823f87405e268ad44"
  license "MIT"
  head "https://github.com/rein-lang/rein.git", branch: "main"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/rein")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/rein --version")
  end
end
