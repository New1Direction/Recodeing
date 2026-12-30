class Recode < Formula
  desc "Frontier coding agent and full-stack app studio you actually own"
  homepage "https://github.com/New1Direction/Recodeing"
  version "1.36.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-apple-darwin.tar.gz"
      sha256 "c20077b2d3324f1e0f80b0a00dc4ccbc64dce51f77b99ee9a1699ea1e2685ff8"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-apple-darwin.tar.gz"
      sha256 "b3de542809e5334f5e15d798f29a26ab6a87862fc9b58ed57b219a40aeb56a66"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-aarch64-unknown-linux-musl.tar.gz"
      sha256 "a25d5bd5f1ca3ac1cf872ed1daca3b34e89afb07205a6ee2a65be9203238a74a"
    end

    on_intel do
      url "https://github.com/New1Direction/Recodeing/releases/download/v#{version}/recode-x86_64-unknown-linux-musl.tar.gz"
      sha256 "ba821d6bb3fd14b2a56109b5f97e3948f8107d953cd2df474e4e98a90e9d60af"
    end
  end

  def install
    bin.install "recode"
  end

  test do
    assert_match "recode", shell_output("#{bin}/recode --version")
  end
end
