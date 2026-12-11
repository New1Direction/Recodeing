class Recode < Formula
  desc "Local-first AI coding IDE & agent orchestrator with Web dashboard, TUI, & Instant Linux Sandbox"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.6.0"
  license "MIT OR Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "ba97d9d3aa2458a03438ea042ef73a55d551e6e14403adfbbbaf9e65aecbfd55"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "252f8f9924b1e62294866576465fa925c00ac010e0a1e26608c76b71fcdf676f"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "7d4a13f59a59a26ffe82bdae20584c349635e314ccdb860d6bd2c4b52526741c"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "1307c89489ca2b64f163bc18077f055502d1e235585c074a74eaac4374bf07e4"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
