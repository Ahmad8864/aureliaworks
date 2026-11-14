# Adds our GNS sources, swaps connections.
get_property(aurelia_done GLOBAL PROPERTY AURELIA_GNS_INJECTED)
if(NOT aurelia_done)
	set_property(GLOBAL PROPERTY AURELIA_GNS_INJECTED TRUE)
	function(aurelia_add_internal)
		get_target_property(srcs GameNetworkingSockets_s SOURCES)
		list(FILTER srcs EXCLUDE REGEX "clientlib/steamnetworkingsockets_connections\\.cpp$")
		list(APPEND srcs "${AURELIA_GNS_INTERNAL}" "${AURELIA_GNS_CONNECTIONS}")
		set_property(TARGET GameNetworkingSockets_s PROPERTY SOURCES ${srcs})
		set_source_files_properties("${AURELIA_GNS_CONNECTIONS}"
			TARGET_DIRECTORY GameNetworkingSockets_s
			PROPERTIES INCLUDE_DIRECTORIES "${AURELIA_GNS_CLIENTLIB}")
	endfunction()
	cmake_language(DEFER CALL aurelia_add_internal)
endif()
