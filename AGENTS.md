# WinBox 构建说明

- Release 编译完成后，必须使用 `upx` 压缩生成的可执行文件以减小体积：
  ```powershell
  cargo build --release
  upx --best target\release\winbox.exe
  ```
