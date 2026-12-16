class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "0.8.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "1bb936db28211d44e01805fc37345c70fe1f96a2bc426a7c789a8966d376c7ab"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "ce5d8ce1f5c9c6bb627e945ab0686a218b6a1833bff48c7deb88ec8c837f6bee"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "fb7ef60663cea2ae5668f5b8d0339a82f6ce81f4688938f84cdcb61f1f73fadd"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "72abc53ffa314383e2f31389f34b839473c0f0ca39b0cb6934adbeaeeec05e18"
    end
  end

  depends_on "deno"
  depends_on "ffmpeg"
  depends_on "mpv"
  depends_on "yt-dlp"

  def install
    bin.install "yfyt"
    doc.install "README.md", "CHANGELOG.md"
  end

  test do
    assert_match "yfyt #{version}", shell_output("#{bin}/yfyt --version")
  end
end
