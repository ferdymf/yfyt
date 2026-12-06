class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "0.4.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "935d44670bd9790226ad5aa4e1a6d660b425016b16f4a31fb14a7406da651be7"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "06eebeda7c02738c198887e31808ccd0eefd4dd28192d9aea30df2608301dfb5"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "c3e19bce611c706c409cda899212f299df0b264f81dbe4d929dd87a7d45359c3"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "c665acd4d67847adcddee8724a98bfb45da19b82aa55453d87ffdcf85a5ad21f"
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
