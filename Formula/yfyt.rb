class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "0.7.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "272811db78da2fe16a315dbbb21ccc93c95843fa5e23705e68da5847fd9e4c25"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "42e1048208520e88d520c7fc3b1dc37141825910cadfd3b694b71bedfa23f6b4"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "435bf790a06d75343d7f835ae3d8a1ffc4a5ceec3c415ea088058ddf8e5c2bfc"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "4cfc64b5fd6c4db9d1e806bb5d451c3fdb281b006d4842f30dd903ca203df2b5"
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
