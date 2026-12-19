// Older networking interface versions over GNS.
//
// A free function taking `self` first
// matches a member call (Itanium ABI).

#include <cstdint>
#include <cstring>
#include <map>
#include <mutex>
#include <vector>

#include <steam/isteamnetworkingsockets.h>
#include <steam/isteamnetworkingutils.h>
#include <steam/steamnetworkingcustomsignaling.h>
#include <steam/steamnetworkingsockets.h>

namespace {

typedef const SteamNetworkingConfigValue_t *Options;

ISteamNetworkingSockets *sockets() { return SteamNetworkingSockets_LibV12(); }
ISteamNetworkingUtils *utils() { return SteamNetworkingUtils_LibV4(); }

template <typename C> C *native();
template <> ISteamNetworkingSockets *native() { return sockets(); }
template <> ISteamNetworkingUtils *native() { return utils(); }

// Same signature in every version.
template <auto M> struct Same;
template <typename C, typename R, typename... A, R (C::*M)(A...)> struct Same<M> {
	static R call(void *, A... args) { return (native<C>()->*M)(args...); }
};

struct Method {
	const char *name;
	const void *slot;
};

template <typename F> const void *slot(F *f) { return reinterpret_cast<const void *>(f); }

#define SOCKETS(name) \
	{ #name, slot(Same<&ISteamNetworkingSockets::name>::call) }
#define UTILS(name) \
	{ #name, slot(Same<&ISteamNetworkingUtils::name>::call) }

const Method SOCKETS_SAME[] = {
	SOCKETS(CreateListenSocketIP),
	SOCKETS(ConnectByIPAddress),
	SOCKETS(CreateListenSocketP2P),
	SOCKETS(ConnectP2P),
	SOCKETS(AcceptConnection),
	SOCKETS(CloseConnection),
	SOCKETS(CloseListenSocket),
	SOCKETS(SetConnectionUserData),
	SOCKETS(GetConnectionUserData),
	SOCKETS(SetConnectionName),
	SOCKETS(GetConnectionName),
	SOCKETS(SendMessageToConnection),
	SOCKETS(FlushMessagesOnConnection),
	SOCKETS(ReceiveMessagesOnConnection),
	SOCKETS(GetConnectionInfo),
	SOCKETS(GetConnectionRealTimeStatus),
	SOCKETS(GetDetailedConnectionStatus),
	SOCKETS(GetListenSocketAddress),
	SOCKETS(CreateSocketPair),
	SOCKETS(ConfigureConnectionLanes),
	SOCKETS(GetIdentity),
	SOCKETS(InitAuthentication),
	SOCKETS(GetAuthenticationStatus),
	SOCKETS(CreatePollGroup),
	SOCKETS(DestroyPollGroup),
	SOCKETS(SetConnectionPollGroup),
	SOCKETS(ReceiveMessagesOnPollGroup),
	SOCKETS(ReceivedRelayAuthTicket),
	SOCKETS(FindRelayAuthTicketForServer),
	SOCKETS(ConnectToHostedDedicatedServer),
	SOCKETS(GetHostedDedicatedServerPort),
	SOCKETS(GetHostedDedicatedServerPOPID),
	SOCKETS(GetHostedDedicatedServerAddress),
	SOCKETS(CreateHostedDedicatedServerListenSocket),
	SOCKETS(GetGameCoordinatorServerLogin),
	SOCKETS(ConnectP2PCustomSignaling),
	SOCKETS(ReceivedP2PCustomSignal),
	SOCKETS(GetCertificateRequest),
	SOCKETS(SetCertificate),
	SOCKETS(ResetIdentity),
	SOCKETS(RunCallbacks),
	SOCKETS(BeginAsyncRequestFakeIP),
	SOCKETS(GetFakeIP),
	SOCKETS(CreateListenSocketP2PFakeIP),
	SOCKETS(GetRemoteFakeIPForConnection),
	SOCKETS(CreateFakeUDPPort),
};

const Method UTILS_SAME[] = {
	UTILS(AllocateMessage),
	UTILS(GetRelayNetworkStatus),
	UTILS(GetLocalPingLocation),
	UTILS(EstimatePingTimeBetweenTwoLocations),
	UTILS(EstimatePingTimeFromLocalHost),
	UTILS(ConvertPingLocationToString),
	UTILS(ParsePingLocationString),
	UTILS(CheckPingDataUpToDate),
	UTILS(GetPingToDataCenter),
	UTILS(GetDirectPingToPOP),
	UTILS(GetPOPCount),
	UTILS(GetPOPList),
	UTILS(GetLocalTimestamp),
	UTILS(SetDebugOutputFunction),
	UTILS(SetConfigValue),
	UTILS(GetConfigValue),
	UTILS(SteamNetworkingIPAddr_ToString),
	UTILS(SteamNetworkingIPAddr_ParseString),
	UTILS(SteamNetworkingIdentity_ToString),
	UTILS(SteamNetworkingIdentity_ParseString),
};

// Up to 012: failures always released.

void send_messages(void *, int count, SteamNetworkingMessage_t *const *messages, int64 *out) {
	if (count <= 0 || !messages)
		return;
	// GNS may clear the array.
	std::vector<SteamNetworkingMessage_t *> copy(messages, messages + count);
	sockets()->SendMessages(count, copy.data(), out, true);
}

const Method SOCKETS_012[] = {
	{"SendMessages", slot(send_messages)},
};

// Up to 011: no connection lanes.

bool quick_status(void *, HSteamNetConnection conn, SteamNetConnectionRealTimeStatus_t *out) {
	return sockets()->GetConnectionRealTimeStatus(conn, out, 0, nullptr) == k_EResultOK;
}

const Method SOCKETS_011[] = {
	{"GetQuickConnectionStatus", slot(quick_status)},
};

// Up to 008: signaling without ports.

class OldRecvContext {
public:
	virtual ISteamNetworkingConnectionSignaling *
	OnConnectRequest(HSteamNetConnection conn, const SteamNetworkingIdentity &peer) = 0;
	virtual void SendRejectionSignal(const SteamNetworkingIdentity &peer, const void *msg,
					 int len) = 0;
};

class RecvContext final : public ISteamNetworkingSignalingRecvContext {
public:
	explicit RecvContext(OldRecvContext *old) : m_old(old) {}
	ISteamNetworkingConnectionSignaling *
	OnConnectRequest(HSteamNetConnection conn, const SteamNetworkingIdentity &peer,
			 int) override {
		return m_old->OnConnectRequest(conn, peer);
	}
	void SendRejectionSignal(const SteamNetworkingIdentity &peer, const void *msg,
				 int len) override {
		m_old->SendRejectionSignal(peer, msg, len);
	}

private:
	OldRecvContext *m_old;
};

HSteamNetConnection connect_signaling(void *, ISteamNetworkingConnectionSignaling *signaling,
				      const SteamNetworkingIdentity *peer, int count,
				      Options options) {
	return sockets()->ConnectP2PCustomSignaling(signaling, peer, 0, count, options);
}

bool received_signal(void *, const void *msg, int len, OldRecvContext *old) {
	if (!old)
		return false;
	RecvContext context(old);
	return sockets()->ReceivedP2PCustomSignal(msg, len, &context);
}

const Method SOCKETS_008[] = {
	{"ConnectP2PCustomSignaling", slot(connect_signaling)},
	{"ReceivedP2PCustomSignal", slot(received_signal)},
};

// Up to 006: receive per listen socket.

std::mutex g_listen_lock;
std::map<HSteamListenSocket, HSteamNetPollGroup> g_listen_groups;

EResult accept_connection(void *, HSteamNetConnection conn) {
	SteamNetConnectionInfo_t info;
	if (sockets()->GetConnectionInfo(conn, &info) &&
	    info.m_hListenSocket != k_HSteamListenSocket_Invalid) {
		std::lock_guard<std::mutex> lock(g_listen_lock);
		HSteamNetPollGroup &group = g_listen_groups[info.m_hListenSocket];
		if (group == k_HSteamNetPollGroup_Invalid)
			group = sockets()->CreatePollGroup();
		sockets()->SetConnectionPollGroup(conn, group);
	}
	return sockets()->AcceptConnection(conn);
}

bool close_listen_socket(void *, HSteamListenSocket listen) {
	bool closed = sockets()->CloseListenSocket(listen);
	std::lock_guard<std::mutex> lock(g_listen_lock);
	auto it = g_listen_groups.find(listen);
	if (it != g_listen_groups.end()) {
		sockets()->DestroyPollGroup(it->second);
		g_listen_groups.erase(it);
	}
	return closed;
}

int receive_on_listen_socket(void *, HSteamListenSocket listen, SteamNetworkingMessage_t **out,
			     int max) {
	HSteamNetPollGroup group = k_HSteamNetPollGroup_Invalid;
	{
		std::lock_guard<std::mutex> lock(g_listen_lock);
		auto it = g_listen_groups.find(listen);
		if (it != g_listen_groups.end())
			group = it->second;
	}
	if (group != k_HSteamNetPollGroup_Invalid)
		return sockets()->ReceiveMessagesOnPollGroup(group, out, max);
	SteamNetworkingIPAddr address;
	// Valid socket, nobody accepted yet.
	return sockets()->GetListenSocketAddress(listen, &address) ? 0 : -1;
}

const Method SOCKETS_006[] = {
	{"AcceptConnection", slot(accept_connection)},
	{"CloseListenSocket", slot(close_listen_socket)},
	{"ReceiveMessagesOnListenSocket", slot(receive_on_listen_socket)},
};

// Up to 004: no option arrays.

HSteamListenSocket listen_ip(void *, const SteamNetworkingIPAddr &address) {
	return sockets()->CreateListenSocketIP(address, 0, nullptr);
}

HSteamNetConnection connect_ip(void *, const SteamNetworkingIPAddr &address) {
	return sockets()->ConnectByIPAddress(address, 0, nullptr);
}

HSteamListenSocket listen_p2p(void *, int port) {
	return sockets()->CreateListenSocketP2P(port, 0, nullptr);
}

HSteamNetConnection connect_p2p(void *, const SteamNetworkingIdentity &peer, int port) {
	return sockets()->ConnectP2P(peer, port, 0, nullptr);
}

EResult send_message(void *, HSteamNetConnection conn, const void *data, uint32 len, int flags) {
	return sockets()->SendMessageToConnection(conn, data, len, flags, nullptr);
}

HSteamNetConnection connect_hosted(void *, const SteamNetworkingIdentity &server, int port) {
	return sockets()->ConnectToHostedDedicatedServer(server, port, 0, nullptr);
}

HSteamListenSocket listen_hosted(void *, int port) {
	return sockets()->CreateHostedDedicatedServerListenSocket(port, 0, nullptr);
}

// Relayed servers: never hosted here.
bool hosted_address(void *, void *) { return false; }

const Method SOCKETS_004[] = {
	{"CreateListenSocketIP", slot(listen_ip)},
	{"ConnectByIPAddress", slot(connect_ip)},
	{"CreateListenSocketP2P", slot(listen_p2p)},
	{"ConnectP2P", slot(connect_p2p)},
	{"SendMessageToConnection", slot(send_message)},
	{"ConnectToHostedDedicatedServer", slot(connect_hosted)},
	{"CreateHostedDedicatedServerListenSocket", slot(listen_hosted)},
	{"GetHostedDedicatedServerAddress001", slot(hosted_address)},
};

// Utils up to 003.

ESteamNetworkingConfigValue first_config(void *) {
	return utils()->IterateGenericEditableConfigValues(k_ESteamNetworkingConfig_Invalid, false);
}

bool config_info(void *, ESteamNetworkingConfigValue value, const char **name,
		 ESteamNetworkingConfigDataType *type, ESteamNetworkingConfigScope *scope,
		 ESteamNetworkingConfigValue *next) {
	const char *found = utils()->GetConfigValueInfo(value, type, scope);
	if (!found)
		return false;
	if (name)
		*name = found;
	if (next)
		*next = utils()->IterateGenericEditableConfigValues(value, false);
	return true;
}

// No relays, so nothing to measure.
bool ping_in_progress(void *) { return false; }

const Method UTILS_003[] = {
	{"GetFirstConfigValue", slot(first_config)},
	{"GetConfigValueInfo", slot(config_info)},
	{"IsPingMeasurementInProgress", slot(ping_in_progress)},
};

template <size_t N> const void *find(const Method (&table)[N], const char *name) {
	for (const Method &method : table)
		if (!std::strcmp(method.name, name))
			return method.slot;
	return nullptr;
}

} // namespace

extern "C" {

// Slot for one method, or null.
__attribute__((visibility("hidden"))) const void *
aurelia_gns_sockets_method(int32_t version, const char *name) {
	const void *found = nullptr;
	if (version <= 4)
		found = find(SOCKETS_004, name);
	if (!found && version <= 6)
		found = find(SOCKETS_006, name);
	if (!found && version <= 8)
		found = find(SOCKETS_008, name);
	if (!found && version <= 11)
		found = find(SOCKETS_011, name);
	if (!found)
		found = find(SOCKETS_012, name);
	return found ? found : find(SOCKETS_SAME, name);
}

__attribute__((visibility("hidden"))) const void *aurelia_gns_utils_method(const char *name) {
	const void *found = find(UTILS_003, name);
	return found ? found : find(UTILS_SAME, name);
}

// Test helper: message for SendMessages.
__attribute__((visibility("hidden"))) void *aurelia_gns_test_message(uint32_t conn,
								    const void *data,
								    int32_t len) {
	SteamNetworkingMessage_t *msg = utils()->AllocateMessage(len);
	std::memcpy(msg->m_pData, data, (size_t)len);
	msg->m_conn = conn;
	msg->m_nFlags = k_nSteamNetworkingSend_Reliable;
	return msg;
}

// Test helper: payload, then release.
__attribute__((visibility("hidden"))) int32_t aurelia_gns_test_take(void *message, void *out,
								   int32_t cap) {
	auto *msg = static_cast<SteamNetworkingMessage_t *>(message);
	int32_t len = msg->m_cbSize < cap ? msg->m_cbSize : cap;
	std::memcpy(out, msg->m_pData, (size_t)len);
	msg->Release();
	return len;
}

} // extern "C"
