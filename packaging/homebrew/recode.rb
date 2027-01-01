class Recode < Formula
  desc "Frontier coding agent and full-stack app studio you actually own"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.37.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "7e2a3734371a4fbedc7d083854b2a433489036a9bc7bdbfa0753e40923ff91ce"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "f0eec42d7020d1813231c549feb7a39036b9a5d1ade938417c1e8eb032a48fe7"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "d1eb7552f6c500d81e0439d7d85635fe939c00a47cab2951d261124ac41899df"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "d86f6f0fdf759943baa3b66e0bf16fd10f56a2ce65ad5936197a83e0974270c2"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
