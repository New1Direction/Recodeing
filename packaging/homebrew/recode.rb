class Recode < Formula
  desc "Local-first AI coding IDE & agent orchestrator with Web dashboard, TUI, & Instant Linux Sandbox"
  homepage "https://github.com/New1Direction/Recodeing"
  version "0.7.0"
  license "MIT OR Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "153cf8e5fac208bf9cd8dad9a0ef1cbd979efd595df645283cd3e13fa54e1603"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "9f420aefbd0d9dd8769e165905fa643075050748d31850ed7c56b8b0997c85d2"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "ca0ce3f683a92fcd0460bc7d403bcafe1efb2b7e95778db00127595b1ed125b0"
    else
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "0769b099d58fb18b7368315e0064e032e02802fcc50c9900405661b1faa24c60"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
