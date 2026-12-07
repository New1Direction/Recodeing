class Recode < Formula
  desc "Local-first AI coding IDE & agent orchestrator with Web dashboard, TUI, & Instant Linux Sandbox"
  homepage "https://github.com/New1Direction/Recodeing"
  version "0.9.7"
  license "MIT OR Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "4f46049aea212612f75fa77bd3ddf6420b580347c8aa37d597cfd26abf195326"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "c7447a13c2891c8d7a53a8697d95c79915493c46d11ffd72790e1e1dcb0ab62a"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "655422571c48deb91f25508db24a3d35f96cba465d249ec860debecb4ad0b1b2"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "0dab991ec5dc9870bfc0d9d88adff2da85e5ebce633d3acdd911725fd644d378"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
