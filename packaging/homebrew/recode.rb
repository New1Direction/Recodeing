class Recode < Formula
  desc "Frontier coding agent and full-stack app studio you actually own"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.38.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "9d6e176d3012cb20143118102ab80a69b57ff3405443c5db66b6dd0e3d5b6b72"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "6ce18bfa321bd4fbe9affe516d09f637be26f6be152958f22c66f237e832596f"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "11d85d2216e63c7883bc815c7c7cb902a668990f375d7f185eb0d033f7007283"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "d54d7dde361a2f85d992261294f94e269f8e736db0bf67d432a02df800520308"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
