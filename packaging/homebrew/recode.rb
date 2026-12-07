class Recode < Formula
  desc "Local-first AI coding IDE & agent orchestrator with Web dashboard, TUI, & Instant Linux Sandbox"
  homepage "https://github.com/New1Direction/Recodeing"
  version "0.9.6"
  license "MIT OR Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "d171b27ac1f811d16d88fbfde77811834b8408d07c3b60b015ddae58f5c6263b"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "346b9bdbeea46f356cdc20a1361ce622da956eaad9b02e0cb6a7ae4e76af5239"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "8c38e23f12f5873cef1c0078a40b72c777815e0d75e8f08f0a995980afd24d66"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "6c1de4701d0f613e5d72f1713f9d9840dfb969cd6b62bc375ea7b88b4397dc2d"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
