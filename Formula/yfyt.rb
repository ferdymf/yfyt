class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "0.4.2"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "4ec6051798f5362f80a7221a66840c2eb19ac72be892024f72b60bb710a5154e"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "c502f169b965064e67348433578c7e38a4ad014f1cad28c476a7e253ffcc4245"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "72912c9c25231e6070e4ac23942e9a8c760a32e4edb455219aed9e0864056d74"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "69f64497dead966f419608b7fa6f531d22b25832309839b5fa94f94ef50b9360"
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
