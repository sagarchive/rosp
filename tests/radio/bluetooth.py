#!/usr/bin/env python3
"""A Bluetooth LE heart-rate sensor to test ROSP's host stack against.

Runs Google's Bumble, an independent Bluetooth implementation: one virtual
controller is offered to ROSP as HCI over TCP, and a second one, on the same
simulated radio, carries the peripheral. Needs `pip install bumble`.
"""

import asyncio
import sys

from bumble import hci
from bumble.controller import Controller
from bumble.core import AdvertisingData, UUID
from bumble.device import Device
from bumble.gatt import Characteristic, CharacteristicValue, Service
from bumble.host import Host
from bumble.link import LocalLink
from bumble.transport import open_transport

PORT = 18100
LONG = bytes(i % 256 for i in range(400))


async def main():
    link = LocalLink()
    server = await open_transport(f"tcp-server:_:{PORT}")
    Controller("ROSP", host_source=server.source, host_sink=server.sink, link=link,
               public_address="F0:F1:F2:F3:F4:F5")

    radio = Controller("sensor", link=link, public_address="C0:C1:C2:C3:C4:C5")
    sensor = Device(name="ROSP-HR", address=hci.Address("C1:22:33:44:55:66"),
                    host=Host(radio, radio))
    written = []
    read = Characteristic.Properties.READ
    readable = Characteristic.READABLE
    rate = Characteristic(UUID.from_16_bits(0x2A37), Characteristic.Properties.NOTIFY,
                          readable, bytes([0, 60]))
    sensor.add_services([
        Service(UUID.from_16_bits(0x180D), [rate]),
        Service(UUID.from_16_bits(0x180F), [
            Characteristic(UUID.from_16_bits(0x2A19), read, readable, bytes([87]))]),
        Service("50DB505C-8AC4-4738-8448-3B1D9CC09CC5", [
            Characteristic("486F64C6-4B5F-4B3B-8AFF-EDE134A8446A", read, readable, LONG),
            Characteristic("552957FB-CF1F-4A31-9535-E78847E1A714",
                           Characteristic.Properties.WRITE, Characteristic.WRITEABLE,
                           CharacteristicValue(write=lambda _, value: written.append(value)))]),
    ])
    sensor.advertising_data = bytes(AdvertisingData([
        (AdvertisingData.COMPLETE_LOCAL_NAME, b"ROSP-HR"),
        (AdvertisingData.INCOMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS, b"\x0d\x18")]))
    await sensor.power_on()
    await sensor.start_advertising(auto_restart=True)
    print("sensor ready", flush=True)
    beat = 60
    while True:
        await asyncio.sleep(0.2)
        beat = 60 + (beat - 59) % 100
        rate.value = bytes([0, beat])
        await sensor.notify_subscribers(rate, rate.value)
        while written:
            print("peer wrote", bytes(written.pop()), flush=True)


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        sys.exit(0)
