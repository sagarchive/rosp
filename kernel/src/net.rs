//! TCP/IP on smoltcp, with every flow attributed to the app that opened it.

use crate::arch::millis;
use crate::virtio::net::Net;
use alloc::{collections::BTreeMap, collections::BTreeSet, collections::VecDeque, vec::Vec};
use rosp_abi::{Error, FLOW_BLOCKED, FLOW_CLOSED, FLOW_DNS, FLOW_OPEN, Flow, SYSTEM_UID};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, dns, tcp};
use smoltcp::time::Instant;
use smoltcp::wire::{DnsQueryType, EthernetAddress, IpAddress, IpCidr, Ipv4Address, Ipv4Cidr};

const HISTORY: usize = 256;
const PER_PROCESS: usize = 16;

struct Socket {
    handle: SocketHandle,
    pid: u32,
    /// Index into `flows`, counted from the first flow ever recorded.
    flow: usize,
}

pub struct Network {
    device: Net,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    dns_server: Option<Ipv4Address>,
    open: BTreeMap<u32, Socket>,
    next_socket: u32,
    next_port: u16,
    /// UIDs allowed to use the network. Everyone else is refused.
    allowed: BTreeSet<u32>,
    flows: VecDeque<Flow>,
    dropped: usize,
}

fn now() -> Instant {
    Instant::from_millis(millis() as i64)
}

impl Network {
    pub fn new(mut device: Net, seed: u64) -> Self {
        let mut config = Config::new(EthernetAddress(device.mac).into());
        config.random_seed = seed;
        let iface = Interface::new(config, &mut device, now());
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        let dns = sockets.add(dns::Socket::new(&[], Vec::new()));
        Network {
            device,
            iface,
            sockets,
            dhcp,
            dns,
            dns_server: None,
            open: BTreeMap::new(),
            next_socket: 1,
            next_port: 49152 + (seed % 16000) as u16,
            allowed: BTreeSet::from([SYSTEM_UID]),
            flows: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Move packets and apply DHCP results.
    pub fn poll(&mut self) {
        self.device.transport.acknowledge();
        self.iface.poll(now(), &mut self.device, &mut self.sockets);
        // `Some(None)` means the lease was lost.
        let dhcp = self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll();
        let change = dhcp.map(|event| match event {
            dhcpv4::Event::Configured(lease) => {
                let servers: Vec<Ipv4Address> = lease.dns_servers.iter().copied().collect();
                Some((lease.address, lease.router, servers))
            }
            dhcpv4::Event::Deconfigured => None,
        });
        match change {
            Some(Some((address, router, servers))) => {
                self.set_address(Some(address));
                if let Some(router) = router {
                    let _ = self.iface.routes_mut().add_default_ipv4_route(router);
                }
                self.dns_server = servers.first().copied();
                let servers: Vec<IpAddress> = servers.into_iter().map(Into::into).collect();
                self.sockets
                    .get_mut::<dns::Socket>(self.dns)
                    .update_servers(&servers);
                crate::log!("network up: {address}");
            }
            Some(None) => {
                self.set_address(None);
                self.iface.routes_mut().remove_default_ipv4_route();
                self.dns_server = None;
            }
            None => {}
        }
        for socket in self.open.values() {
            let tcp = self.sockets.get::<tcp::Socket>(socket.handle);
            if tcp.state() == tcp::State::Closed
                && let Some(flow) = socket.flow.checked_sub(self.dropped)
                && let Some(flow) = self.flows.get_mut(flow)
            {
                flow.state = FLOW_CLOSED;
            }
        }
    }

    fn set_address(&mut self, address: Option<Ipv4Cidr>) {
        self.iface.update_ip_addrs(|list| {
            list.clear();
            if let Some(address) = address {
                let _ = list.push(IpCidr::Ipv4(address));
            }
        });
    }

    pub fn set_policy(&mut self, uid: u32, allow: bool, pids: &[u32]) {
        if allow {
            self.allowed.insert(uid);
            return;
        }
        self.allowed.remove(&uid);
        // Revoking also cuts connections that are already open.
        for pid in pids {
            self.close_all(*pid);
        }
    }

    pub fn flows(&self, count: usize) -> impl Iterator<Item = &Flow> {
        self.flows
            .iter()
            .skip(self.flows.len().saturating_sub(count))
    }

    fn record(&mut self, uid: u32, pid: u32, ip: Ipv4Address, port: u16, state: u16) -> usize {
        if self.flows.len() == HISTORY {
            self.flows.pop_front();
            self.dropped += 1;
        }
        self.flows.push_back(Flow {
            uid,
            pid,
            remote_ip: ip.to_bits(),
            remote_port: port,
            state,
            started_ms: millis(),
            ..Flow::default()
        });
        self.dropped + self.flows.len() - 1
    }

    fn count(&mut self, id: u32, sent: usize, received: usize) {
        let flow = self
            .open
            .get(&id)
            .and_then(|s| s.flow.checked_sub(self.dropped));
        if let Some(flow) = flow.and_then(|f| self.flows.get_mut(f)) {
            flow.sent += sent as u64;
            flow.received += received as u64;
        }
    }

    /// Start a connection. Policy is checked first, so a refused app sends
    /// nothing, not even a SYN.
    pub fn connect(&mut self, uid: u32, pid: u32, ip: u32, port: u16) -> Result<u32, Error> {
        let ip = Ipv4Address::from_bits(ip);
        if !self.allowed.contains(&uid) {
            self.record(uid, pid, ip, port, FLOW_BLOCKED);
            return Err(Error::Denied);
        }
        if port == 0 {
            return Err(Error::Invalid);
        }
        if self.open.values().filter(|s| s.pid == pid).count() >= PER_PROCESS {
            return Err(Error::Busy);
        }
        let buffer = || tcp::SocketBuffer::new(alloc::vec![0; 16 << 10]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        self.next_port = self.next_port.checked_add(1).unwrap_or(49152);
        socket
            .connect(self.iface.context(), (ip, port), self.next_port)
            .map_err(|_| Error::Unreachable)?;
        let handle = self.sockets.add(socket);
        let id = self.next_socket;
        self.next_socket += 1;
        let flow = self.record(uid, pid, ip, port, FLOW_OPEN);
        self.open.insert(id, Socket { handle, pid, flow });
        self.poll();
        Ok(id)
    }

    fn socket(&mut self, pid: u32, id: u32) -> Result<&mut tcp::Socket<'static>, Error> {
        match self.open.get(&id) {
            Some(s) if s.pid == pid => Ok(self.sockets.get_mut::<tcp::Socket>(s.handle)),
            _ => Err(Error::NotFound),
        }
    }

    /// `None` while the handshake is in progress.
    pub fn connected(&mut self, pid: u32, id: u32) -> Option<Result<(), Error>> {
        match self.socket(pid, id).map(|s| s.state()) {
            Ok(tcp::State::SynSent | tcp::State::SynReceived) => None,
            Ok(tcp::State::Closed) => Some(Err(Error::Refused)),
            Ok(_) => Some(Ok(())),
            Err(e) => Some(Err(e)),
        }
    }

    /// `None` if the send buffer is full.
    pub fn send(&mut self, pid: u32, id: u32, data: &[u8]) -> Option<Result<usize, Error>> {
        let sent = match self.socket(pid, id) {
            Ok(s) if !s.may_send() => return Some(Err(Error::Gone)),
            Ok(s) => s.send_slice(data).unwrap_or(0),
            Err(e) => return Some(Err(e)),
        };
        if sent == 0 && !data.is_empty() {
            return None;
        }
        self.count(id, sent, 0);
        self.poll();
        Some(Ok(sent))
    }

    /// `None` if nothing has arrived. Empty at end of stream.
    pub fn receive(&mut self, pid: u32, id: u32, cap: usize) -> Option<Result<Vec<u8>, Error>> {
        let socket = match self.socket(pid, id) {
            Ok(s) => s,
            Err(e) => return Some(Err(e)),
        };
        if !socket.can_recv() {
            return (!socket.may_recv()).then(|| Ok(Vec::new()));
        }
        let mut data = alloc::vec![0; cap.min(16 << 10)];
        let n = socket.recv_slice(&mut data).unwrap_or(0);
        data.truncate(n);
        self.count(id, 0, n);
        self.poll();
        Some(Ok(data))
    }

    pub fn close(&mut self, pid: u32, id: u32) -> Result<(), Error> {
        self.socket(pid, id)?.close();
        self.poll();
        if let Some(socket) = self.open.remove(&id) {
            if let Some(flow) = socket.flow.checked_sub(self.dropped)
                && let Some(flow) = self.flows.get_mut(flow)
            {
                flow.state = FLOW_CLOSED;
            }
            // The FIN is out; a peer that never answers costs nothing more.
            self.sockets.get_mut::<tcp::Socket>(socket.handle).abort();
            self.poll();
            self.sockets.remove(socket.handle);
        }
        Ok(())
    }

    pub fn close_all(&mut self, pid: u32) {
        let mine = self.open.iter().filter(|(_, s)| s.pid == pid);
        for id in mine.map(|(id, _)| *id).collect::<Vec<_>>() {
            let _ = self.close(pid, id);
        }
    }

    /// Start a DNS query. It is a flow like any other: subject to policy and
    /// recorded, since names can carry data out.
    pub fn resolve(&mut self, uid: u32, pid: u32, name: &str) -> Result<dns::QueryHandle, Error> {
        let server = self.dns_server.unwrap_or(Ipv4Address::UNSPECIFIED);
        if !self.allowed.contains(&uid) {
            self.record(uid, pid, server, 53, FLOW_BLOCKED);
            return Err(Error::Denied);
        }
        if self.dns_server.is_none() {
            return Err(Error::Unreachable);
        }
        self.record(uid, pid, server, 53, FLOW_DNS);
        let dns = self.sockets.get_mut::<dns::Socket>(self.dns);
        let query = dns
            .start_query(self.iface.context(), name, DnsQueryType::A)
            .map_err(|_| Error::Invalid)?;
        self.poll();
        Ok(query)
    }

    pub fn resolved(&mut self, query: dns::QueryHandle) -> Option<Result<u32, Error>> {
        let dns = self.sockets.get_mut::<dns::Socket>(self.dns);
        match dns.get_query_result(query) {
            Ok(addresses) => Some(
                addresses
                    .iter()
                    .map(|a| match a {
                        IpAddress::Ipv4(a) => a.to_bits(),
                    })
                    .next()
                    .ok_or(Error::NotFound),
            ),
            Err(dns::GetQueryResultError::Pending) => None,
            Err(dns::GetQueryResultError::Failed) => Some(Err(Error::NotFound)),
        }
    }

    pub fn cancel(&mut self, query: dns::QueryHandle) {
        self.sockets
            .get_mut::<dns::Socket>(self.dns)
            .cancel_query(query);
    }
}
