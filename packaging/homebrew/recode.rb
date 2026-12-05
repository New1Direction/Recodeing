class Recode < Formula
  desc "Local-first AI coding IDE & agent orchestrator with Web dashboard, TUI, & Instant Linux Sandbox"
  homepage "https://github.com/New1Direction/Recodeing"
  version "0.8.3"
  license "MIT OR Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "bb4d2b083234bc64eb9ca202a5e823800ff8ca069f24d37a2536ada352bda4cb"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "696af0e623d02d0c33fe564d41e0181dcfb645c693433f24630e67ad93b72005"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "cf8708a52ea14a273360dedfb6cc66e1786d2e8b8de75fe92777c4700f51ff77"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "83ca1730e206659b91e8968dbe579a72a2d431068f581aa3cc965d807285c559"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
