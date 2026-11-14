# Adds gns_internal.cpp to GNS.
get_property(aurelia_done GLOBAL PROPERTY AURELIA_GNS_INJECTED)
if(NOT aurelia_done)
	set_property(GLOBAL PROPERTY AURELIA_GNS_INJECTED TRUE)
	function(aurelia_add_internal)
		target_sources(GameNetworkingSockets_s PRIVATE "${AURELIA_GNS_INTERNAL}")
	endfunction()
	cmake_language(DEFER CALL aurelia_add_internal)
endif()
