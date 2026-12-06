class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "0.4.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "ca2837a04afea388c6b5c0eb4a3323f59ae6a9ea20122724d8399b3b76df082d"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "2a6c15491b80910ee20e30c78185fce69ee233ef57f706e15ae49b6ebaa01225"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "9b86d65ef06d0333db302bc372e47c36e8f34ff5c6bafd9fff96757c783692a7"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "251cfeddb9ba41905c1814ff6fb34d123740ab94fce31b7684b5ba5cd2afb4d8"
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
