# Risk register

| # | Risk | Impact | Response |
|---|------|--------|----------|
| R1 | Android's API is enormous, and most apps use much more of it than ROSP has | Few real apps run | Choose APIs by measuring real APKs. Keep failures explicit |
| R2 | Phone hardware needs vendor firmware and undocumented GPU, modem and camera drivers | No phone support | The kernel uses only what every phone shares, and the screen the bootloader leaves on. Consider Linux as a driver host for the rest |
| R3 | Popular apps need Google Play Services | They will not run | Out of scope by decision. State it plainly to users |
| R4 | Native libraries expect Linux system calls and Bionic | Most games and many apps fail | M8. The kernel needs a Linux-compatible call layer |
| R5 | The kernel is new and has had no outside review | Undiscovered sandbox escapes | Fuzzing and isolation tests in CI. Do not store real data on ROSP |
| R6 | The interpreter is slow and has no JIT | Poor performance and battery life | M15. Measure first |
| R7 | Trademark and API licensing (the Android name, Java APIs) | Legal exposure | Get legal advice before distributing or marketing |
| R8 | The repository has no license | Others cannot legally use or contribute | The owner must choose one |
| R9 | A driver for a power or touch chip is wrong on real hardware | The phone hangs or restarts | Regulators get the lowest voltage mainline Linux allows on that phone, every wait has a limit, the safe image starts without the drivers, and a [virtual Moto G3](phone.md#the-virtual-moto-g3) fails the test when ROSP does what the chip forbids |

## Known security gaps

- User programs load at fixed addresses (no ASLR).
- The system image is checked against a hash inside the kernel, but nothing checks the kernel.
- The data disk is neither encrypted nor authenticated.
- The verifier does not track register types. See the architecture notes for why this cannot break the sandbox.
- One core and no hyperthreading, so speculative-execution attacks between processes have not been considered.
- Devices are trusted to read and write only the memory they are given: there is no IOMMU.
