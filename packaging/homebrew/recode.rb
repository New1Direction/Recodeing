class Recode < Formula
  desc "Frontier coding agent and full-stack app studio you actually own"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.35.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "735d37a9db6002066815836c44b215ef774a9f10a803ca2fb67009976008222a"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "2deca972edcf5bb3dc90c2ed2989bc5c13444bd204c16cc4b661ada6027d374b"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "f851891ac784884e7bbabf5b56ba8a85b76ab4ae59110c33157559313d899ecc"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "6227535bf64990ff2242b3e9bc76427cd74802925f8b1e81fb44d8248711a2de"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
