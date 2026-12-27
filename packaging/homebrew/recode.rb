class Recode < Formula
  desc "Frontier coding agent and full-stack app studio you actually own"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.31.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "a37afc3a7b36a010e13711453eb77016eaf5a5c273955272a3671168ff8cd220"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "93780b44f06617c2cd64f9ad46656b58c5f831608ecf0e10ec46aa622847f61f"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "7c6b7dbcee11c63148c02151505464fe6751cdbdfd067a7f43298253e9730b20"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "aaaadde78794754033f20bf7a42986c69cf375c60e2aba87983ac88e9b58a7fb"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
